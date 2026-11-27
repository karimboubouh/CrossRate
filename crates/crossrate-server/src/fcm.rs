//! Firebase Cloud Messaging HTTP v1 delivery.
//!
//! Messages are data-only: the Android plugin builds the notification exactly
//! once in both foreground and background, which avoids double alerts.

use crate::push::{PushError, MARKET_ALERT_TTL_MS};
use crate::types::{PendingPush, PushToken};
use crossrate_core::util::now_ms;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const TOKEN_TTL_SECS: i64 = 50 * 60;
const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

#[derive(Clone)]
pub struct FcmConfig {
    pub project_id: String,
    pub client_email: String,
    pub private_key: EncodingKey,
    pub token_uri: String,
}

#[derive(Deserialize)]
struct ServiceAccount {
    project_id: String,
    client_email: String,
    private_key: String,
    #[serde(default = "default_token_uri")]
    token_uri: String,
}

fn default_token_uri() -> String {
    TOKEN_URI.to_string()
}

impl FcmConfig {
    pub fn from_service_account(json: &str) -> anyhow::Result<Self> {
        let account: ServiceAccount = serde_json::from_str(json)?;
        let key = EncodingKey::from_rsa_pem(account.private_key.as_bytes())?;
        Ok(Self {
            project_id: account.project_id,
            client_email: account.client_email,
            private_key: key,
            token_uri: account.token_uri,
        })
    }
}

#[derive(Serialize)]
struct Claims {
    iss: String,
    scope: String,
    aud: String,
    iat: i64,
    exp: i64,
}

#[derive(Deserialize)]
struct OAuthResponse {
    access_token: Option<String>,
    expires_in: Option<i64>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DataMessage<'a> {
    title: &'a str,
    body: &'a str,
    event_id: &'a str,
    observation_ts: String,
    kind: &'a str,
}

#[derive(Serialize)]
struct AndroidConfig<'a> {
    priority: &'a str,
    ttl: String,
}

#[derive(Serialize)]
struct Message<'a> {
    token: &'a str,
    data: DataMessage<'a>,
    android: AndroidConfig<'a>,
}

#[derive(Serialize)]
struct SendBody<'a> {
    message: Message<'a>,
}

pub struct FcmSender {
    config: FcmConfig,
    client: reqwest::Client,
    token: Arc<Mutex<Option<(String, i64)>>>,
    /// Serializes OAuth refreshes without holding the cache lock across I/O.
    refresh: Mutex<()>,
}

impl FcmSender {
    pub fn new(config: FcmConfig) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            config,
            client,
            token: Arc::new(Mutex::new(None)),
            refresh: Mutex::new(()),
        })
    }

    async fn cached_token(&self, now: i64) -> Option<String> {
        let cached = self.token.lock().await;
        cached
            .as_ref()
            .and_then(|(token, expires)| (now < *expires).then(|| token.clone()))
    }

    async fn access_token(&self, force_refresh: bool) -> Result<String, PushError> {
        let now = now_ms() / 1_000;
        if !force_refresh {
            if let Some(token) = self.cached_token(now).await {
                return Ok(token);
            }
        }

        // Only one task may perform the network refresh, but the cache lock is
        // released while awaiting so other senders are never blocked on OAuth.
        let _refreshing = self.refresh.lock().await;

        // Double-check: another task may have refreshed while we waited.
        let now = now_ms() / 1_000;
        if !force_refresh {
            if let Some(token) = self.cached_token(now).await {
                return Ok(token);
            }
        }

        let claims = Claims {
            iss: self.config.client_email.clone(),
            scope: SCOPE.to_string(),
            aud: self.config.token_uri.clone(),
            iat: now,
            exp: now + 3_600,
        };
        let assertion = encode(&Header::new(Algorithm::RS256), &claims, &self.config.private_key)
            .map_err(|error| PushError::Permanent(format!("FCM signing failed: {error}")))?;
        let response = self
            .client
            .post(&self.config.token_uri)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ])
            .send()
            .await
            .map_err(|error| PushError::Transient(format!("FCM OAuth request failed: {error}")))?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let detail = serde_json::from_str::<OAuthResponse>(&body)
                .ok()
                .and_then(|value| value.error_description.or(value.error))
                .unwrap_or(body);
            return Err(if status.as_u16() == 429 || status.is_server_error() {
                PushError::Transient(format!("FCM OAuth HTTP {status}: {detail}"))
            } else {
                PushError::Permanent(format!("FCM OAuth HTTP {status}: {detail}"))
            });
        }
        let parsed: OAuthResponse = serde_json::from_str(&body)
            .map_err(|error| PushError::Permanent(format!("FCM OAuth response: {error}")))?;
        let token = parsed
            .access_token
            .ok_or_else(|| PushError::Permanent("FCM OAuth returned no token".to_string()))?;
        let expires = now + parsed.expires_in.unwrap_or(3_600).min(TOKEN_TTL_SECS);
        *self.token.lock().await = Some((token.clone(), expires));
        Ok(token)
    }

    pub async fn send(
        &self,
        token: &PushToken,
        event: &PendingPush,
    ) -> Result<(), PushError> {
        match self.attempt(token, event, false).await {
            Err(PushError::Permanent(error)) if error.contains("HTTP 401") => {
                self.attempt(token, event, true).await
            }
            result => result,
        }
    }

    async fn attempt(
        &self,
        token: &PushToken,
        event: &PendingPush,
        force_refresh: bool,
    ) -> Result<(), PushError> {
        let access = self.access_token(force_refresh).await?;
        let body = SendBody {
            message: Message {
                token: &token.token,
                data: DataMessage {
                    title: &event.title,
                    body: &event.body,
                    event_id: &event.id,
                    observation_ts: event.observation_ts.to_string(),
                    kind: &event.kind,
                },
                android: AndroidConfig {
                    priority: "high",
                    ttl: format!(
                        "{}s",
                        ((event.observation_ts + MARKET_ALERT_TTL_MS - now_ms()).max(1_000)) / 1_000
                    ),
                },
            },
        };
        let response = self
            .client
            .post(format!(
                "https://fcm.googleapis.com/v1/projects/{}/messages:send",
                self.config.project_id
            ))
            .header("authorization", format!("Bearer {access}"))
            .json(&body)
            .send()
            .await
            .map_err(|error| PushError::Transient(format!("FCM request failed: {error}")))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let text = response.text().await.unwrap_or_default();
        Err(map_error(status.as_u16(), &text))
    }
}

pub fn map_error(status: u16, body: &str) -> PushError {
    let parsed: Option<serde_json::Value> = serde_json::from_str(body).ok();
    let error_status = parsed
        .as_ref()
        .and_then(|value| value.pointer("/error/status"))
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let message = parsed
        .as_ref()
        .and_then(|value| value.pointer("/error/message"))
        .and_then(|value| value.as_str())
        .unwrap_or(body)
        .to_string();

    match status {
        401 => PushError::Permanent(format!("FCM HTTP 401: {message}")),
        404 => PushError::InvalidToken(format!("FCM token is no longer registered: {message}")),
        400
            if message.contains("registration token")
                || message.contains("not a valid FCM registration token")
                || error_status == "INVALID_ARGUMENT" && message.to_ascii_lowercase().contains("token") =>
        {
            PushError::InvalidToken(format!("FCM rejected token: {message}"))
        }
        429 | 500 | 502 | 503 | 504 => {
            PushError::Transient(format!("FCM transient HTTP {status}: {message}"))
        }
        _ => PushError::Permanent(format!("FCM HTTP {status}: {message}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_fcm_errors() {
        assert!(matches!(
            map_error(404, r#"{"error":{"status":"NOT_FOUND","message":"Requested entity was not found."}}"#),
            PushError::InvalidToken(_)
        ));
        assert!(matches!(
            map_error(
                400,
                r#"{"error":{"status":"INVALID_ARGUMENT","message":"The registration token is not a valid FCM registration token"}}"#
            ),
            PushError::InvalidToken(_)
        ));
        assert!(matches!(
            map_error(503, r#"{"error":{"status":"UNAVAILABLE","message":"try again"}}"#),
            PushError::Transient(_)
        ));
        assert!(matches!(
            map_error(401, r#"{"error":{"message":"auth"}}"#),
            PushError::Permanent(_)
        ));
    }
}
