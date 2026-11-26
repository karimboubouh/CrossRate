//! Server-side domain records shared by storage, monitors and the API.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub label: String,
    pub created_at: i64,
    pub revoked_at: Option<i64>,
    pub settings_rev: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    pub id: String,
    pub label: String,
    pub created_at: i64,
    pub revoked_at: Option<i64>,
    pub settings_rev: u64,
    pub push_platform: Option<String>,
    pub push_invalid: bool,
    pub snapshot_ts: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct PushToken {
    pub device_id: String,
    pub token: String,
    pub platform: String,
    pub apns_environment: Option<String>,
    pub invalid: bool,
}

/// A notification that must be persisted in the same transaction as the state
/// transition that produced it, before any delivery attempt.
#[derive(Debug, Clone)]
pub struct PushDraft {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub observation_ts: i64,
    pub expires_at: i64,
}

impl PushDraft {
    pub fn market_alert(title: String, body: String, observation_ts: i64) -> Self {
        Self {
            id: crate::token::new_id("evt"),
            kind: "market_alert".to_string(),
            title,
            body,
            observation_ts,
            expires_at: observation_ts + crate::push::MARKET_ALERT_TTL_MS,
        }
    }

    pub fn test_alert(title: String, body: String, now: i64) -> Self {
        Self {
            id: crate::token::new_id("evt"),
            kind: "test_alert".to_string(),
            title,
            body,
            observation_ts: now,
            expires_at: now + crate::push::MARKET_ALERT_TTL_MS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingPush {
    pub id: String,
    pub device_id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub observation_ts: i64,
    pub expires_at: i64,
    pub attempts: u32,
    pub token: Option<PushToken>,
    pub device_revoked: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorHealth {
    /// `starting`, `polling`, `ok`, `error`, `revoked` or `stopped`.
    pub state: String,
    pub revision: u64,
    pub last_poll_ms: Option<i64>,
    pub last_success_ms: Option<i64>,
    pub next_poll_ms: Option<i64>,
    pub last_error: Option<String>,
    pub stale: bool,
}

impl Default for MonitorHealth {
    fn default() -> Self {
        Self {
            state: "starting".to_string(),
            revision: 0,
            last_poll_ms: None,
            last_success_ms: None,
            next_poll_ms: None,
            last_error: None,
            stale: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveSettingsResult {
    Updated(u64),
    Conflict(u64),
    Revoked,
}
