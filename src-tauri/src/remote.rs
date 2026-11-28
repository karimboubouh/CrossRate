//! Mobile transport: the same UI commands, backed by the Dokploy monitor over
//! HTTPS instead of the local desktop engine.
//!
//! Credentials are stored only through the native plugin (Keychain / Keystore).
//! The bearer token is never returned to JavaScript and never written to the
//! settings file or logs.

use crate::settings as settings_store;
use crossrate_core::model::{RemoteSettings, Settings, Snapshot};
use crossrate_core::util::now_ms;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_crossrate_mobile::{
    CredentialKeyRequest, CredentialSetRequest, CrossrateMobileExt,
};
use tokio::sync::{Mutex, RwLock};

const CREDENTIAL_KEY: &str = "server_credentials";
const NTFY_KEY: &str = "ntfy_topic";
/// Refuse to call an arbitrary monitor URL over plain HTTP except on a loopback
/// or emulator host used during development.
fn validate_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 300 {
        return Err("Enter the monitoring server URL".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let local = lower.starts_with("http://localhost")
        || lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://10.0.2.2")
        || lower.starts_with("http://[::1]");
    if !lower.starts_with("https://") && !local {
        return Err("The server URL must use HTTPS".to_string());
    }
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("The server URL must start with https://".to_string());
    }
    Ok(trimmed.to_string())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredCredentials {
    base_url: String,
    token: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatus {
    pub configured: bool,
    pub connected: bool,
    pub base_url: Option<String>,
    pub last_success_ms: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteHealth {
    pub state: String,
    pub revision: u64,
    pub last_poll_ms: Option<i64>,
    pub last_success_ms: Option<i64>,
    pub next_poll_ms: Option<i64>,
    pub last_error: Option<String>,
    pub stale: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsEnvelope {
    revision: u64,
    settings: RemoteSettings,
}

#[derive(Deserialize)]
struct SnapshotEnvelope {
    snapshot: Option<Snapshot>,
    health: RemoteHealth,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: Option<ApiMessage>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MobileCache {
    revision: Option<u64>,
    settings: Option<RemoteSettings>,
    snapshot: Option<Snapshot>,
}

fn cache_path(app: &AppHandle) -> std::path::PathBuf {
    settings_store::dir(app).join("mobile-cache.json")
}

fn read_cache(app: &AppHandle) -> MobileCache {
    std::fs::read(cache_path(app))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_cache(app: &AppHandle, cache: &MobileCache) {
    let dir = settings_store::dir(app);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = cache_path(app);
    let tmp = path.with_extension("json.tmp");
    if let Ok(bytes) = serde_json::to_vec(cache) {
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

#[derive(Deserialize)]
struct ApiMessage {
    message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationOpen {
    pub event_id: String,
    pub observation_ts: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushState {
    pub permission: String,
    pub registered: bool,
    pub ntfy_topic: Option<String>,
    pub ntfy_enabled: bool,
}

pub struct RemoteState {
    http: reqwest::Client,
    app: RwLock<Option<AppHandle>>,
    credentials: RwLock<Option<StoredCredentials>>,
    local: RwLock<Settings>,
    revision: RwLock<Option<u64>>,
    remote_settings: RwLock<Option<RemoteSettings>>,
    snapshot: RwLock<Option<Snapshot>>,
    health: RwLock<Option<RemoteHealth>>,
    last_success_ms: AtomicI64,
    last_error: RwLock<Option<String>>,
    last_push_token: RwLock<Option<String>>,
    push_permission: RwLock<Option<String>>,
    ntfy_topic: RwLock<Option<String>>,
    opened_event: RwLock<Option<NotificationOpen>>,
    /// Coalesces the five-second client refresh and manual refresh requests.
    sync_lock: Mutex<()>,
}

impl RemoteState {
    pub fn new(local: Settings, http: reqwest::Client) -> Self {
        Self {
            http,
            app: RwLock::new(None),
            credentials: RwLock::new(None),
            local: RwLock::new(local),
            revision: RwLock::new(None),
            remote_settings: RwLock::new(None),
            snapshot: RwLock::new(None),
            health: RwLock::new(None),
            last_success_ms: AtomicI64::new(0),
            last_error: RwLock::new(None),
            last_push_token: RwLock::new(None),
            push_permission: RwLock::new(None),
            ntfy_topic: RwLock::new(None),
            opened_event: RwLock::new(None),
            sync_lock: Mutex::new(()),
        }
    }

    /// Load the token from Keychain/Keystore at app start. No network request:
    /// the first screen refresh performs the authenticated check.
    pub async fn restore(&self, app: &AppHandle) {
        *self.app.write().await = Some(app.clone());
        let request = CredentialKeyRequest {
            key: CREDENTIAL_KEY.to_string(),
        };
        let value = match app.crossrate_mobile().secure_get(request) {
            Ok(value) => value.value,
            Err(error) => {
                self.set_error(format!("Could not read stored credentials: {error}"))
                    .await;
                None
            }
        };
        let Some(raw) = value else { return };
        let Ok(mut credentials) = serde_json::from_str::<StoredCredentials>(&raw) else {
            self.set_error("Stored server credentials are unreadable".to_string())
                .await;
            return;
        };
        credentials.base_url = match validate_base_url(&credentials.base_url) {
            Ok(url) => url,
            Err(error) => {
                self.set_error(error).await;
                return;
            }
        };
        *self.credentials.write().await = Some(credentials);

        // The free ntfy fallback uses a per-device topic instead of APNs/FCM.
        if let Ok(value) = app.crossrate_mobile().secure_get(CredentialKeyRequest {
            key: NTFY_KEY.to_string(),
        }) {
            if let Some(topic) = value.value.filter(|topic| !topic.trim().is_empty()) {
                *self.ntfy_topic.write().await = Some(topic);
            }
        }

        // Load the last acknowledged settings/snapshot so a cold launch while
        // the server is down can still render offline data truthfully.
        let cache = read_cache(app);
        if cache.revision.is_some() {
            *self.revision.write().await = cache.revision;
        }
        if cache.settings.is_some() {
            *self.remote_settings.write().await = cache.settings;
        }
        if cache.snapshot.is_some() {
            *self.snapshot.write().await = cache.snapshot;
            *self.health.write().await = Some(RemoteHealth {
                state: "offline".to_string(),
                stale: true,
                ..RemoteHealth::default()
            });
        }
    }

    async fn credentials(&self) -> Result<StoredCredentials, String> {
        self.credentials
            .read()
            .await
            .clone()
            .ok_or_else(|| "Connect to your CrossRate server first".to_string())
    }

    async fn set_error(&self, message: String) {
        eprintln!("[crossrate] remote monitor error: {message}");
        *self.last_error.write().await = Some(message);
    }

    async fn persist_cache(&self) {
        let Some(app) = self.app.read().await.clone() else {
            return;
        };
        let cache = MobileCache {
            revision: *self.revision.read().await,
            settings: self.remote_settings.read().await.clone(),
            snapshot: self.snapshot.read().await.clone(),
        };
        write_cache(&app, &cache);
    }

    fn url(credentials: &StoredCredentials, path: &str) -> String {
        format!("{}{}", credentials.base_url, path)
    }

    fn auth(credentials: &StoredCredentials) -> String {
        format!("Bearer {}", credentials.token)
    }

    pub async fn status(&self) -> ConnectionStatus {
        let credentials = self.credentials.read().await.clone();
        let last_success = self.last_success_ms.load(Ordering::Relaxed);
        ConnectionStatus {
            configured: credentials.is_some(),
            connected: credentials.is_some()
                && last_success > 0
                && now_ms() - last_success < 30_000,
            base_url: credentials.map(|value| value.base_url),
            last_success_ms: (last_success > 0).then_some(last_success),
            last_error: self.last_error.read().await.clone(),
        }
    }

    pub async fn connect(
        &self,
        app: &AppHandle,
        base_url: &str,
        token: &str,
    ) -> Result<ConnectionStatus, String> {
        self.connect_inner(app, base_url, token, true).await
    }

    /// Debug/simulator helper: same real server check and secure storage, but
    /// does not raise the notification permission prompt during automation.
    pub async fn debug_connect(
        &self,
        app: &AppHandle,
        base_url: &str,
        token: &str,
    ) -> Result<ConnectionStatus, String> {
        self.connect_inner(app, base_url, token, false).await
    }

    async fn connect_inner(
        &self,
        app: &AppHandle,
        base_url: &str,
        token: &str,
        request_push: bool,
    ) -> Result<ConnectionStatus, String> {
        let base_url = validate_base_url(base_url)?;
        let token = token.trim();
        if token.is_empty() || token.len() > 512 {
            return Err("Enter the device token from `crossrate-server device create`".to_string());
        }
        let credentials = StoredCredentials {
            base_url: base_url.clone(),
            token: token.to_string(),
        };

        // Verify the URL and token before persisting anything.
        let settings = self.fetch_settings(&credentials).await?;

        let payload = serde_json::to_string(&credentials)
            .map_err(|error| format!("Could not store credentials: {error}"))?;
        app.crossrate_mobile()
            .secure_set(CredentialSetRequest {
                key: CREDENTIAL_KEY.to_string(),
                value: payload,
            })
            .map_err(|error| format!("Could not store credentials securely: {error}"))?;

        *self.credentials.write().await = Some(credentials);
        *self.revision.write().await = Some(settings.revision);
        *self.remote_settings.write().await = Some(settings.settings);
        self.last_success_ms.store(now_ms(), Ordering::Relaxed);
        *self.last_error.write().await = None;
        if request_push {
            self.register_push().await;
        }
        Ok(self.status().await)
    }
    pub async fn disconnect(&self, app: &AppHandle) -> Result<(), String> {
        app.crossrate_mobile()
            .secure_delete(CredentialKeyRequest {
                key: CREDENTIAL_KEY.to_string(),
            })
            .map_err(|error| format!("Could not remove stored credentials: {error}"))?;
        *self.credentials.write().await = None;
        *self.revision.write().await = None;
        *self.remote_settings.write().await = None;
        *self.snapshot.write().await = None;
        *self.health.write().await = None;
        self.last_success_ms.store(0, Ordering::Relaxed);
        *self.last_error.write().await = None;
        Ok(())
    }

    async fn fetch_settings(
        &self,
        credentials: &StoredCredentials,
    ) -> Result<SettingsEnvelope, String> {
        let response = self
            .http
            .get(Self::url(credentials, "/v1/settings"))
            .header(reqwest::header::AUTHORIZATION, Self::auth(credentials))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|error| format!("Could not reach the monitoring server: {error}"))?;
        parse_json(response).await
    }

    pub async fn get_settings(&self) -> Result<Settings, String> {
        let credentials = self.credentials().await?;
        match self.fetch_settings(&credentials).await {
            Ok(envelope) => {
                *self.revision.write().await = Some(envelope.revision);
                *self.remote_settings.write().await = Some(envelope.settings.clone());
                self.last_success_ms.store(now_ms(), Ordering::Relaxed);
                *self.last_error.write().await = None;
                self.persist_cache().await;
                let local = self.local.read().await.clone();
                Ok(envelope.settings.apply_to(&local))
            }
            Err(error) => {
                self.set_error(error.clone()).await;
                // Keep the last acknowledged configuration available offline.
                let cached = self.remote_settings.read().await.clone();
                match cached {
                    Some(settings) => {
                        let local = self.local.read().await.clone();
                        Ok(settings.apply_to(&local))
                    }
                    None => Err(error),
                }
            }
        }
    }

    pub async fn save_settings(
        &self,
        app: &AppHandle,
        settings: Settings,
    ) -> Result<Settings, String> {
        let credentials = self.credentials().await?;
        let Some(revision) = *self.revision.read().await else {
            return Err("Reload the server configuration before saving".to_string());
        };
        let remote = RemoteSettings::from(&settings);
        let body = serde_json::json!({ "revision": revision, "settings": remote });

        let response = self
            .http
            .put(Self::url(&credentials, "/v1/settings"))
            .header(reqwest::header::AUTHORIZATION, Self::auth(&credentials))
            .json(&body)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|error| format!("Could not save: {error}. Your edits are still here."))?;

        if response.status() == reqwest::StatusCode::CONFLICT {
            // Pull the newest revision so the next attempt can succeed, but do
            // not overwrite the user's draft.
            if let Ok(envelope) = parse_json::<SettingsEnvelope>(response).await {
                *self.revision.write().await = Some(envelope.revision);
                *self.remote_settings.write().await = Some(envelope.settings);
            }
            return Err(
                "The server configuration changed. Review your edits and save again.".to_string(),
            );
        }

        let envelope: SettingsEnvelope = parse_json(response)
            .await
            .map_err(|error| format!("Could not save: {error}. Your edits are still here."))?;

        // Server acknowledged: now persist local-only fields (theme, sound).
        settings_store::save(app, &settings)?;
        *self.local.write().await = settings.clone();
        *self.revision.write().await = Some(envelope.revision);
        *self.remote_settings.write().await = Some(envelope.settings.clone());
        self.last_success_ms.store(now_ms(), Ordering::Relaxed);
        *self.last_error.write().await = None;
        self.persist_cache().await;
        Ok(envelope.settings.apply_to(&settings))
    }

    async fn sync_snapshot(&self) -> Result<Option<Snapshot>, String> {
        let credentials = self.credentials().await?;
        let _guard = self.sync_lock.lock().await;

        let response = self
            .http
            .get(Self::url(&credentials, "/v1/snapshot"))
            .header(reqwest::header::AUTHORIZATION, Self::auth(&credentials))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|error| format!("Server unreachable: {error}"))?;
        let envelope: SnapshotEnvelope = parse_json(response).await?;

        if let Some(revision) = Some(envelope.health.revision).filter(|value| *value > 0) {
            *self.revision.write().await = Some(revision);
        }
        *self.snapshot.write().await = envelope.snapshot.clone();
        *self.health.write().await = Some(envelope.health);
        self.last_success_ms.store(now_ms(), Ordering::Relaxed);
        *self.last_error.write().await = None;
        self.persist_cache().await;
        Ok(envelope.snapshot)
    }

    /// Fetch a fresh server snapshot. On failure the last snapshot (with its
    /// original timestamp) is returned and health reports the outage.
    pub async fn get_snapshot(&self) -> Result<Option<Snapshot>, String> {
        self.sync_push().await;
        match self.sync_snapshot().await {
            Ok(snapshot) => Ok(snapshot),
            Err(error) => {
                self.set_error(error.clone()).await;
                let mut health = self.health.write().await;
                let previous = health.clone().unwrap_or_default();
                *health = Some(RemoteHealth {
                    state: "offline".to_string(),
                    last_error: Some(error.clone()),
                    stale: true,
                    last_poll_ms: previous.last_poll_ms,
                    last_success_ms: previous.last_success_ms,
                    next_poll_ms: previous.next_poll_ms,
                    revision: previous.revision,
                });
                Ok(self.snapshot.read().await.clone())
            }
        }
    }

    pub async fn monitor_health(&self) -> Option<RemoteHealth> {
        self.health.read().await.clone()
    }

    /// Consume a notification tap exactly once. The UI opens the dashboard and
    /// immediately refreshes when this returns an event.
    pub async fn take_notification_open(&self) -> Option<NotificationOpen> {
        self.opened_event.write().await.take()
    }

    pub async fn push_state(&self) -> PushState {
        let ntfy_topic = self.ntfy_topic.read().await.clone();
        PushState {
            permission: self
                .push_permission
                .read()
                .await
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            registered: self.last_push_token.read().await.is_some(),
            ntfy_enabled: ntfy_topic.is_some(),
            ntfy_topic,
        }
    }

    /// Enable the free, accountless ntfy fallback. The topic is stored in the
    /// platform secure store and registered as this device's push token.
    pub async fn enroll_ntfy(&self, app: &AppHandle, rotate: bool) -> Result<PushState, String> {
        let existing = self.ntfy_topic.read().await.clone();
        let topic = match existing {
            Some(topic) if !rotate => topic,
            _ => {
                use rand::RngCore;
                let mut bytes = [0u8; 16];
                rand::rngs::OsRng.fill_bytes(&mut bytes);
                let mut topic = String::from("cr-");
                for byte in bytes {
                    topic.push_str(&format!("{byte:02x}"));
                }
                app.crossrate_mobile()
                    .secure_set(CredentialSetRequest {
                        key: NTFY_KEY.to_string(),
                        value: topic.clone(),
                    })
                    .map_err(|error| format!("Could not store the ntfy topic: {error}"))?;
                *self.ntfy_topic.write().await = Some(topic.clone());
                *self.last_push_token.write().await = None;
                topic
            }
        };
        self.register_ntfy(&topic, true).await?;
        Ok(self.push_state().await)
    }

    async fn register_ntfy(&self, topic: &str, force: bool) -> Result<(), String> {
        if !force && self.last_push_token.read().await.as_deref() == Some(topic) {
            return Ok(());
        }
        let credentials = self.credentials().await?;
        let body = serde_json::json!({ "token": topic, "platform": "ntfy" });
        let response = self
            .http
            .put(Self::url(&credentials, "/v1/push-token"))
            .header(reqwest::header::AUTHORIZATION, Self::auth(&credentials))
            .json(&body)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|error| format!("Could not register ntfy: {error}"))?;
        if response.status().is_success() {
            *self.last_push_token.write().await = Some(topic.to_string());
            Ok(())
        } else {
            Err(api_error(response).await)
        }
    }

    /// Register/refresh the native push token with the server. Native tokens
    /// arrive asynchronously, so this is called from each visible refresh.
    async fn sync_push(&self) {
        if let Some(topic) = self.ntfy_topic.read().await.clone() {
            if let Err(error) = self.register_ntfy(&topic, false).await {
                self.set_error(format!("Could not refresh ntfy registration: {error}"))
                    .await;
            }
            return;
        }
        let Some(app) = self.app.read().await.clone() else {
            return;
        };
        let Ok(status) = app.crossrate_mobile().push_status() else {
            return;
        };
        *self.push_permission.write().await = Some(status.permission.clone());
        if let Some(event_id) = status.opened_event_id {
            *self.opened_event.write().await = Some(NotificationOpen {
                event_id,
                observation_ts: status.opened_observation_ts,
            });
        }
        if status.permission != "granted" {
            return;
        }
        let Some(token) = status.token else {
            return;
        };
        if self.last_push_token.read().await.as_deref() == Some(token.as_str()) {
            return;
        }
        let Ok(credentials) = self.credentials().await else {
            return;
        };
        let platform = if cfg!(target_os = "ios") { "ios" } else { "android" };
        let body = serde_json::json!({
            "token": token,
            "platform": platform,
            "apnsEnvironment": status.apns_environment,
        });
        let response = self
            .http
            .put(Self::url(&credentials, "/v1/push-token"))
            .header(reqwest::header::AUTHORIZATION, Self::auth(&credentials))
            .json(&body)
            .timeout(Duration::from_secs(15))
            .send()
            .await;
        if let Ok(response) = response {
            if response.status().is_success() {
                *self.last_push_token.write().await = Some(token);
            } else {
                let detail = api_error(response).await;
                self.set_error(format!("Could not register notifications: {detail}"))
                    .await;
            }
        }
    }

    /// Ask the OS for notification permission and start token registration.
    pub async fn register_push(&self) {
        if let Some(app) = self.app.read().await.clone() {
            if let Ok(status) = app.crossrate_mobile().push_register() {
                if let Some(event_id) = status.opened_event_id {
                    *self.opened_event.write().await = Some(NotificationOpen {
                        event_id,
                        observation_ts: status.opened_observation_ts,
                    });
                }
            }
            self.sync_push().await;
        }
    }

    pub async fn refresh_now(&self) -> Result<(), String> {
        let credentials = self.credentials().await?;
        let before = self.snapshot.read().await.as_ref().map(|snapshot| snapshot.ts);

        let response = self
            .http
            .post(Self::url(&credentials, "/v1/refresh"))
            .header(reqwest::header::AUTHORIZATION, Self::auth(&credentials))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|error| format!("Could not request a refresh: {error}"))?;
        if !response.status().is_success() {
            return Err(api_error(response).await);
        }

        // The server polls immediately, but the upstream call takes time. Wait
        // for a changed observation instead of reporting success too early.
        for _ in 0..16 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if let Ok(Some(snapshot)) = self.sync_snapshot().await {
                if before != Some(snapshot.ts) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    pub async fn discover_pay_methods(
        &self,
        fiat: &str,
        side: &str,
    ) -> Result<Vec<String>, String> {
        let credentials = self.credentials().await?;
        let url = Self::url(
            &credentials,
            &format!("/v1/pay-methods?fiat={fiat}&side={side}"),
        );
        let response = self
            .http
            .get(url)
            .header(reqwest::header::AUTHORIZATION, Self::auth(&credentials))
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|error| format!("Could not load payment methods: {error}"))?;
        #[derive(Deserialize)]
        struct PayMethods {
            methods: Vec<String>,
        }
        let body: PayMethods = parse_json(response).await?;
        Ok(body.methods)
    }

    pub async fn test_alert(&self) -> Result<(), String> {
        let credentials = self.credentials().await?;
        let response = self
            .http
            .post(Self::url(&credentials, "/v1/test-alert"))
            .header(reqwest::header::AUTHORIZATION, Self::auth(&credentials))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|error| format!("Could not request a test alert: {error}"))?;
        if !response.status().is_success() {
            return Err(api_error(response).await);
        }
        Ok(())
    }
}

async fn parse_json<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> Result<T, String> {
    if !response.status().is_success() {
        return Err(api_error(response).await);
    }
    response
        .json::<T>()
        .await
        .map_err(|error| format!("Unexpected server response: {error}"))
}

async fn api_error(response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<ErrorEnvelope>(&body)
        .ok()
        .and_then(|envelope| envelope.error)
        .and_then(|error| error.message)
        .filter(|message| !message.trim().is_empty());
    match message {
        Some(message) => message,
        None if body.trim().is_empty() => format!("Server returned HTTP {status}"),
        None => format!("Server returned HTTP {status}"),
    }
}

#[tauri::command]
pub async fn get_connection_status(
    state: tauri::State<'_, crate::state::AppState>,
) -> Result<ConnectionStatus, String> {
    Ok(state.remote.status().await)
}

#[tauri::command]
pub async fn connect_server(
    app: AppHandle,
    state: tauri::State<'_, crate::state::AppState>,
    base_url: String,
    token: String,
) -> Result<ConnectionStatus, String> {
    state.remote.connect(&app, &base_url, &token).await
}

#[tauri::command]
pub async fn disconnect_server(
    app: AppHandle,
    state: tauri::State<'_, crate::state::AppState>,
) -> Result<(), String> {
    state.remote.disconnect(&app).await
}

#[tauri::command]
pub async fn get_monitor_health(
    state: tauri::State<'_, crate::state::AppState>,
) -> Result<Option<RemoteHealth>, String> {
    Ok(state.remote.monitor_health().await)
}

#[tauri::command]
pub async fn take_notification_open(
    state: tauri::State<'_, crate::state::AppState>,
) -> Result<Option<NotificationOpen>, String> {
    Ok(state.remote.take_notification_open().await)
}

#[tauri::command]
pub async fn get_push_status(
    state: tauri::State<'_, crate::state::AppState>,
) -> Result<PushState, String> {
    Ok(state.remote.push_state().await)
}

#[tauri::command]
pub async fn register_push(
    state: tauri::State<'_, crate::state::AppState>,
) -> Result<(), String> {
    state.remote.register_push().await;
    Ok(())
}

#[tauri::command]
pub async fn enroll_ntfy(
    app: AppHandle,
    state: tauri::State<'_, crate::state::AppState>,
    rotate: Option<bool>,
) -> Result<PushState, String> {
    state.remote.enroll_ntfy(&app, rotate.unwrap_or(false)).await
}

/// Restore credentials once the app state and plugin are ready.
pub async fn restore(app: &AppHandle) {
    if let Some(state) = app.try_state::<crate::state::AppState>() {
        state.remote.restore(app).await;
    }
}
