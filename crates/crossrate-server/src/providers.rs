//! Selects the configured push providers from server environment variables.

use crate::apns::{ApnsConfig, ApnsSender};
use crate::fcm::{FcmConfig, FcmSender};
use crate::ntfy::{NtfyConfig, NtfySender};
use crate::push::{PushError, PushSender};
use crate::types::{PendingPush, PushToken};
use jsonwebtoken::EncodingKey;
use std::sync::Arc;

/// Provider credentials are supplied by the deployment environment, never by
/// device clients. A partially configured provider is disabled with a warning
/// rather than half-starting.
pub struct CompositeSender {
    apns: Option<ApnsSender>,
    fcm: Option<FcmSender>,
    ntfy: Option<NtfySender>,
}

impl CompositeSender {
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        let apns = match apns_from_env() {
            Ok(Some(config)) => match ApnsSender::new(config) {
                Ok(sender) => Some(sender),
                Err(error) => {
                    tracing::error!(error = %error, "APNs sender disabled");
                    None
                }
            },
            Ok(None) => None,
            Err(error) => {
                tracing::error!(error = %error, "APNs configuration invalid; continuing without APNs");
                None
            }
        };
        let fcm = match fcm_from_env() {
            Ok(Some(config)) => match FcmSender::new(config) {
                Ok(sender) => Some(sender),
                Err(error) => {
                    tracing::error!(error = %error, "FCM sender disabled");
                    None
                }
            },
            Ok(None) => None,
            Err(error) => {
                tracing::error!(error = %error, "FCM configuration invalid; continuing without FCM");
                None
            }
        };
        let ntfy = match std::env::var("CROSSRATE_NTFY_URL") {
            Ok(base_url) if !base_url.trim().is_empty() => Some(NtfySender::new(NtfyConfig {
                base_url: base_url.trim().trim_end_matches('/').to_string(),
                access_token: std::env::var("CROSSRATE_NTFY_TOKEN")
                    .ok()
                    .filter(|value| !value.trim().is_empty()),
            })?),
            _ => None,
        };
        if apns.is_none() && fcm.is_none() && ntfy.is_none() {
            return Ok(None);
        }
        Ok(Some(Self { apns, fcm, ntfy }))
    }

    pub fn is_configured(&self) -> bool {
        self.apns.is_some() || self.fcm.is_some() || self.ntfy.is_some()
    }
}

fn apns_from_env() -> anyhow::Result<Option<ApnsConfig>> {
    let path = std::env::var("CROSSRATE_APNS_KEY_PATH")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let key_id = std::env::var("CROSSRATE_APNS_KEY_ID")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let team_id = std::env::var("CROSSRATE_APNS_TEAM_ID")
        .ok()
        .filter(|value| !value.trim().is_empty());
    if path.is_none() && key_id.is_none() && team_id.is_none() {
        return Ok(None);
    }
    let (Some(path), Some(key_id), Some(team_id)) = (path, key_id, team_id) else {
        tracing::warn!("APNs is partially configured; push for iOS stays disabled");
        return Ok(None);
    };
    let pem = std::fs::read(&path)?;
    Ok(Some(ApnsConfig {
        key_id,
        team_id,
        topic: std::env::var("CROSSRATE_APNS_TOPIC")
            .unwrap_or_else(|_| "com.crossrate.mobile".to_string()),
        key: EncodingKey::from_ec_pem(&pem)?,
    }))
}

fn fcm_from_env() -> anyhow::Result<Option<FcmConfig>> {
    let Ok(path) = std::env::var("CROSSRATE_FCM_SERVICE_ACCOUNT_PATH") else {
        return Ok(None);
    };
    if path.trim().is_empty() {
        return Ok(None);
    }
    let json = std::fs::read_to_string(&path)?;
    Ok(Some(FcmConfig::from_service_account(&json)?))
}

#[async_trait::async_trait]
impl PushSender for CompositeSender {
    async fn send(&self, token: &PushToken, event: &PendingPush) -> Result<(), PushError> {
        match token.platform.as_str() {
            "ios" => match &self.apns {
                Some(apns) => apns.send(token, event).await,
                None => Err(PushError::Permanent(
                    "APNs is not configured on this server".to_string(),
                )),
            },
            "android" => match &self.fcm {
                Some(fcm) => fcm.send(token, event).await,
                None => Err(PushError::Permanent(
                    "FCM is not configured on this server".to_string(),
                )),
            },
            "ntfy" => match &self.ntfy {
                Some(ntfy) => ntfy.send(token, event).await,
                None => Err(PushError::Permanent(
                    "ntfy is not configured on this server".to_string(),
                )),
            },            other => Err(PushError::Permanent(format!(
                "unknown push platform: {other}"
            ))),
        }
    }
}

/// Build the sender used by the HTTP service. Returns `(sender, configured)`.
pub fn sender_from_env() -> (Arc<dyn PushSender>, bool) {
    match CompositeSender::from_env() {
        Ok(Some(sender)) => {
            let configured = sender.is_configured();
            (Arc::new(sender), configured)
        }
        Ok(None) => (Arc::new(crate::push::DisabledSender), false),
        Err(error) => {
            tracing::error!(error = %error, "invalid push provider configuration");
            (Arc::new(crate::push::DisabledSender), false)
        }
    }
}
