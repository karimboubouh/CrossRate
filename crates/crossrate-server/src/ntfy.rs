//! ntfy delivery: the zero-account fallback for phones when paid APNs/FCM
//! credentials are unavailable.
//!
//! Each device owns one unguessable topic. The server publishes a JSON message;
//! the ntfy app displays it while the phone is locked, and the `click` field
//! opens CrossRate directly through the `crossrate://` scheme.

use crate::push::{PushError, MARKET_ALERT_TTL_MS};
use crate::types::{PendingPush, PushToken};
use serde::Serialize;
use std::time::Duration;

pub const DEFAULT_CLICK_URL: &str = "crossrate://dashboard";

#[derive(Clone)]
pub struct NtfyConfig {
    /// e.g. `https://ntfy.sh` or a self-hosted ntfy base URL.
    pub base_url: String,
    /// Optional access token for a protected topic/server.
    pub access_token: Option<String>,
}

#[derive(Serialize)]
struct NtfyMessage<'a> {
    topic: &'a str,
    title: &'a str,
    message: &'a str,
    priority: u8,
    tags: [&'static str; 1],
    click: &'static str,
    /// ntfy accepts a Unix timestamp; keep the alert's original observation.
    timestamp: i64,
}

pub struct NtfySender {
    config: NtfyConfig,
    client: reqwest::Client,
}

impl NtfySender {
    pub fn new(config: NtfyConfig) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self { config, client })
    }

    pub async fn send(
        &self,
        token: &PushToken,
        event: &PendingPush,
    ) -> Result<(), PushError> {
        if !valid_topic(&token.token) {
            return Err(PushError::InvalidToken(
                "invalid ntfy topic; refresh the device token".to_string(),
            ));
        }
        // Drop obviously expired work before making a public HTTP call.
        if event.observation_ts + MARKET_ALERT_TTL_MS <= crossrate_core::util::now_ms() {
            return Err(PushError::Permanent("alert expired".to_string()));
        }

        let body = NtfyMessage {
            topic: &token.token,
            title: &event.title,
            message: &event.body,
            priority: 4,
            tags: ["moneybag"],
            click: DEFAULT_CLICK_URL,
            timestamp: event.observation_ts / 1_000,
        };
        let mut request = self
            .client
            .post(&self.config.base_url)
            .json(&body);
        if let Some(access) = &self.config.access_token {
            request = request.bearer_auth(access);
        }
        let response = request
            .send()
            .await
            .map_err(|error| PushError::Transient(format!("ntfy request failed: {error}")))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let text = response.text().await.unwrap_or_default();
        Err(map_error(status.as_u16(), &text))
    }
}

pub fn valid_topic(topic: &str) -> bool {
    !topic.is_empty()
        && topic.len() <= 64
        && topic
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

pub fn map_error(status: u16, body: &str) -> PushError {
    let detail = body.trim().to_string();
    match status {
        400 | 404 | 405 | 413 => {
            PushError::InvalidToken(format!("ntfy rejected the topic: {detail}"))
        }
        401 | 403 => PushError::Permanent(format!("ntfy authorization failed: {detail}")),
        408 | 429 | 500 | 502 | 503 | 504 => {
            PushError::Transient(format!("ntfy transient HTTP {status}: {detail}"))
        }
        _ => PushError::Permanent(format!("ntfy HTTP {status}: {detail}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_topics() {
        assert!(valid_topic("cr-a1b2c3"));
        assert!(valid_topic("ABC_123"));
        assert!(!valid_topic(""));
        assert!(!valid_topic("has space"));
        assert!(!valid_topic("slash/topic"));
        assert!(!valid_topic(&"x".repeat(65)));
    }

    #[test]
    fn classifies_errors() {
        assert!(matches!(map_error(400, "bad"), PushError::InvalidToken(_)));
        assert!(matches!(map_error(429, "slow down"), PushError::Transient(_)));
        assert!(matches!(map_error(401, "no"), PushError::Permanent(_)));
    }
}
