//! APNs HTTP/2 delivery using a provider token (JWT ES256).
//!
//! The private key never leaves the server. Tokens are cached and refreshed
//! well before Apple's one-hour limit.

use crate::push::{PushError, MARKET_ALERT_TTL_MS};
use crate::types::{PendingPush, PushToken};
use crossrate_core::util::now_ms;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

const PRODUCTION_URL: &str = "https://api.push.apple.com";
const SANDBOX_URL: &str = "https://api.sandbox.push.apple.com";
const TOKEN_TTL_SECS: i64 = 50 * 60;

#[derive(Clone)]
pub struct ApnsConfig {
    pub key_id: String,
    pub team_id: String,
    pub topic: String,
    pub key: EncodingKey,
}

#[derive(Serialize)]
struct Claims {
    iss: String,
    iat: i64,
}

#[derive(Serialize)]
struct Aps {
    alert: Alert,
    sound: String,
    #[serde(rename = "thread-id")]
    thread_id: String,
}

#[derive(Serialize)]
struct Alert {
    title: String,
    body: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Payload<'a> {
    aps: Aps,
    event_id: &'a str,
    observation_ts: i64,
    kind: &'a str,
}

pub struct ApnsSender {
    config: ApnsConfig,
    client: reqwest::Client,
    token: Arc<Mutex<Option<(String, i64)>>>,
}

impl ApnsSender {
    pub fn new(config: ApnsConfig) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .http2_prior_knowledge()
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            config,
            client,
            token: Arc::new(Mutex::new(None)),
        })
    }

    async fn provider_token(&self) -> Result<String, PushError> {
        let mut cached = self.token.lock().await;
        let now = now_ms() / 1_000;
        if let Some((token, expires)) = cached.as_ref() {
            if now < *expires {
                return Ok(token.clone());
            }
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.config.key_id.clone());
        let claims = Claims {
            iss: self.config.team_id.clone(),
            iat: now,
        };
        let token = encode(&header, &claims, &self.config.key)
            .map_err(|error| PushError::Permanent(format!("APNs signing failed: {error}")))?;
        *cached = Some((token.clone(), now + TOKEN_TTL_SECS));
        Ok(token)
    }

    pub async fn send(
        &self,
        token: &PushToken,
        event: &PendingPush,
    ) -> Result<(), PushError> {
        let provider = self.provider_token().await?;
        let host = if token.apns_environment.as_deref() == Some("production") {
            PRODUCTION_URL
        } else {
            SANDBOX_URL
        };
        let payload = Payload {
            aps: Aps {
                alert: Alert {
                    title: event.title.clone(),
                    body: event.body.clone(),
                },
                sound: "default".to_string(),
                thread_id: "crossrate".to_string(),
            },
            event_id: &event.id,
            observation_ts: event.observation_ts,
            kind: &event.kind,
        };
        let body = serde_json::to_vec(&payload)
            .map_err(|error| PushError::Permanent(format!("APNs payload: {error}")))?;
        let expiration = (event.observation_ts + MARKET_ALERT_TTL_MS) / 1_000;

        let response = self
            .client
            .post(format!("{host}/3/device/{}", token.token))
            .header("authorization", format!("bearer {provider}"))
            .header("apns-topic", &self.config.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-expiration", expiration.to_string())
            .body(body)
            .send()
            .await
            .map_err(|error| PushError::Transient(format!("APNs request failed: {error}")))?;

        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let text = response.text().await.unwrap_or_default();
        Err(map_error(status.as_u16(), &text))
    }
}

pub fn map_error(status: u16, body: &str) -> PushError {
    let reason = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("reason").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_else(|| body.trim().to_string());
    match status {
        410 => PushError::InvalidToken("APNs token is no longer valid".to_string()),
        400
            if reason.contains("BadDeviceToken")
                || reason.contains("Unregistered")
                || reason.contains("DeviceTokenNotForTopic") =>
        {
            PushError::InvalidToken(format!("APNs rejected token: {reason}"))
        }
        403 => PushError::Permanent(format!("APNs authentication failed: {reason}")),
        429 | 500 | 502 | 503 | 504 => {
            PushError::Transient(format!("APNs transient HTTP {status}: {reason}"))
        }
        _ => PushError::Permanent(format!("APNs HTTP {status}: {reason}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_apns_errors() {
        assert_eq!(
            map_error(410, r#"{"reason":"Unregistered"}"#),
            PushError::InvalidToken("APNs token is no longer valid".to_string())
        );
        assert_eq!(
            map_error(400, r#"{"reason":"BadDeviceToken"}"#),
            PushError::InvalidToken("APNs rejected token: BadDeviceToken".to_string())
        );
        assert!(matches!(
            map_error(503, r#"{"reason":"ServiceUnavailable"}"#),
            PushError::Transient(_)
        ));
        assert!(matches!(
            map_error(403, r#"{"reason":"InvalidProviderToken"}"#),
            PushError::Permanent(_)
        ));
    }
}
