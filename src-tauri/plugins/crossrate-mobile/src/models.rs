use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialSetRequest {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialKeyRequest {
    pub key: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialValue {
    pub value: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushStatus {
    /// `granted`, `denied`, `prompt` or `unsupported`.
    pub permission: String,
    pub token: Option<String>,
    pub apns_environment: Option<String>,
    pub opened_event_id: Option<String>,
    pub opened_observation_ts: Option<i64>,
    pub error: Option<String>,
}
