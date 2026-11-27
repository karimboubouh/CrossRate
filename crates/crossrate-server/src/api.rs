//! HTTP API. Every `/v1` route authenticates a device bearer token and is
//! scoped to that device's own monitor.

use crate::db::settings_from_remote;
use crate::push::MARKET_ALERT_TTL_MS;
use crate::types::PushDraft;
use crate::state::{AppState, TEST_ALERT_COOLDOWN_MS};
use crate::token;
use crate::types::{Device, MonitorHealth, SaveSettingsResult};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use crossrate_core::alert::alert_text;
use crossrate_core::model::{normalize_fiat, LegSide, RemoteSettings};
use crossrate_core::util::now_ms;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(health))
        .route("/v1/settings", get(get_settings).put(put_settings))
        .route("/v1/snapshot", get(get_snapshot))
        .route("/v1/refresh", post(refresh))
        .route("/v1/pay-methods", get(pay_methods))
        .route("/v1/push-token", put(put_push_token))
        .route("/v1/test-alert", post(test_alert))
        .with_state(state)
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    extra: Option<Value>,
    retry_after: Option<u64>,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "invalid_token", message)
    }

    fn conflict(code: &'static str, message: impl Into<String>, extra: Option<Value>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code,
            message: message.into(),
            extra,
            retry_after: None,
        }
    }

    fn too_many(message: impl Into<String>, retry_after: u64) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "rate_limited",
            message: message.into(),
            extra: None,
            retry_after: Some(retry_after),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }

    fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, "upstream_error", message)
    }

    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            extra: None,
            retry_after: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({
            "error": { "code": self.code, "message": self.message }
        });
        if let Some(extra) = self.extra {
            if let Some(object) = body.as_object_mut() {
                if let Some(extra) = extra.as_object() {
                    for (key, value) in extra {
                        object.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        let mut response = (self.status, Json(body)).into_response();
        if let Some(seconds) = self.retry_after {
            if let Ok(value) = seconds.to_string().parse() {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
        }
        response
    }
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(error = %error, "internal service error");
    ApiError::internal("internal service error")
}

async fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<Device, ApiError> {
    let header = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("missing bearer token"))?;
    let token = header
        .strip_prefix("Bearer ")
        .or_else(|| header.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| ApiError::unauthorized("malformed authorization header"))?;

    state
        .db
        .find_device_by_token_hash(&token::hash_token(token))
        .await
        .map_err(internal)?
        .ok_or_else(|| ApiError::unauthorized("unknown or revoked device token"))
}

async fn health(State(state): State<Arc<AppState>>) -> Response {
    let database_ok = state.db.health_check().await.is_ok();
    let devices = state.db.count_devices(false).await.unwrap_or(0);
    let active = state.db.count_devices(true).await.unwrap_or(0);
    let monitors = state.monitors.active_count().await;

    let status = if database_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(json!({
            "status": if database_ok { "ok" } else { "degraded" },
            "database": if database_ok { "ok" } else { "error" },
            "devices": devices,
            "activeDevices": active,
            "monitors": monitors,
            "pushConfigured": state.push_configured,
            "version": AppState::version(),
            "uptimeMs": now_ms() - state.started_at,
        })),
    )
        .into_response()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsResponse {
    revision: u64,
    settings: RemoteSettings,
}

async fn get_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<SettingsResponse>, ApiError> {
    let device = authenticate(&state, &headers).await?;
    // A device created after boot may not have a monitor yet.
    state.ensure_monitor(&device.id).await;
    let (revision, settings) = state
        .db
        .load_settings(&device.id)
        .await
        .map_err(internal)?
        .unwrap_or_else(|| (device.settings_rev, RemoteSettings::default()));
    Ok(Json(SettingsResponse { revision, settings }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PutSettings {
    revision: Option<u64>,
    settings: RemoteSettings,
}

async fn put_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PutSettings>,
) -> Result<Json<SettingsResponse>, ApiError> {
    let device = authenticate(&state, &headers).await?;
    let expected = body.revision.ok_or_else(|| {
        ApiError::conflict(
            "revision_required",
            "a settings revision is required to avoid overwriting newer configuration",
            None,
        )
    })?;

    // Validate against the same rules as the desktop, then store the sanitized
    // remote projection (never local theme/sound/autostart fields).
    let validated = body
        .settings
        .validate()
        .map_err(ApiError::bad_request)?;
    let settings = RemoteSettings::from(&validated);

    match state
        .db
        .save_settings(&device.id, expected, &settings)
        .await
        .map_err(internal)?
    {
        SaveSettingsResult::Updated(revision) => {
            state.wake_or_start_monitor(&device.id).await;
            Ok(Json(SettingsResponse { revision, settings }))
        }
        SaveSettingsResult::Conflict(current) => Err(ApiError::conflict(
            "revision_conflict",
            "settings were changed by another request",
            Some(json!({ "revision": current })),
        )),
        SaveSettingsResult::Revoked => Err(ApiError::unauthorized("device revoked")),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotResponse {
    revision: u64,
    snapshot: Option<crossrate_core::model::Snapshot>,
    health: MonitorHealth,
}

async fn get_snapshot(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<SnapshotResponse>, ApiError> {
    let device = authenticate(&state, &headers).await?;
    // Snapshot reads also ensure a monitor exists for devices created after boot.
    state.ensure_monitor(&device.id).await;
    let snapshot = state.db.load_snapshot(&device.id).await.map_err(internal)?;
    let health = state
        .monitors
        .health(&device.id)
        .await
        .unwrap_or_default();
    Ok(Json(SnapshotResponse {
        revision: device.settings_rev,
        snapshot,
        health,
    }))
}

async fn refresh(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let device = authenticate(&state, &headers).await?;
    state.wake_or_start_monitor(&device.id).await;
    Ok(Json(json!({ "queued": true })))
}

#[derive(Deserialize)]
struct PayQuery {
    fiat: String,
    side: String,
}

#[derive(Serialize)]
struct PayMethodsResponse {
    methods: Vec<String>,
}

async fn pay_methods(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<PayQuery>,
) -> Result<Json<PayMethodsResponse>, ApiError> {
    let _device = authenticate(&state, &headers).await?;
    let fiat = normalize_fiat(&query.fiat)
        .ok_or_else(|| ApiError::bad_request("fiat must be a 3-letter code"))?;
    let side = LegSide::parse(&query.side)
        .ok_or_else(|| ApiError::bad_request("side must be buy or sell"))?;
    let key = format!("{fiat}-{}", side.trade_type());

    if let Some(methods) = state.cached_pay_methods(&key).await {
        return Ok(Json(PayMethodsResponse { methods }));
    }
    let methods = crossrate_core::binance::discover_pay_methods(&state.http, &fiat, side)
        .await
        .map_err(ApiError::bad_gateway)?;
    state.store_pay_methods(key, methods.clone()).await;
    Ok(Json(PayMethodsResponse { methods }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PutPushToken {
    token: String,
    platform: String,
    apns_environment: Option<String>,
}

async fn put_push_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PutPushToken>,
) -> Result<StatusCode, ApiError> {
    let device = authenticate(&state, &headers).await?;
    let platform = body.platform.to_ascii_lowercase();
    if !matches!(platform.as_str(), "ios" | "android" | "ntfy") {
        return Err(ApiError::bad_request(
            "platform must be ios, android or ntfy",
        ));
    }
    let token = body.token.trim();
    if token.is_empty() || token.len() > 4_096 {
        return Err(ApiError::bad_request("invalid push token"));
    }
    let environment = if platform == "ntfy" {
        if !crate::ntfy::valid_topic(token) {
            return Err(ApiError::bad_request(
                "ntfy topics use 1–64 letters, digits, '_' or '-'",
            ));
        }
        None
    } else {
        match (platform.as_str(), body.apns_environment.as_deref()) {
            ("ios", Some("sandbox" | "production")) => body.apns_environment.clone(),
            ("ios", Some(_)) => {
                return Err(ApiError::bad_request(
                    "apnsEnvironment must be sandbox or production",
                ))
            }
            ("ios", None) => {
                return Err(ApiError::bad_request(
                    "apnsEnvironment is required for iOS",
                ))
            }
            (_, environment) => environment.map(str::to_string),
        }
    };

    state
        .db
        .save_push_token(&device.id, token, &platform, environment.as_deref())
        .await
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn test_alert(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let device = authenticate(&state, &headers).await?;

    let token = state
        .db
        .load_push_token(&device.id)
        .await
        .map_err(internal)?;
    match token {
        Some(token) if !token.invalid => {}
        _ => {
            return Err(ApiError::conflict(
                "push_token_missing",
                "register a valid push token before sending a test alert",
                None,
            ))
        }
    }

    let now = now_ms();
    {
        let mut limits = state.test_alerts.lock().await;
        if let Some(last) = limits.get(&device.id) {
            let elapsed = now - last;
            if elapsed < TEST_ALERT_COOLDOWN_MS {
                let retry = ((TEST_ALERT_COOLDOWN_MS - elapsed) / 1_000).max(1) as u64;
                return Err(ApiError::too_many(
                    "test alerts are limited to one per 30 seconds",
                    retry,
                ));
            }
        }
        limits.insert(device.id.clone(), now);
    }

    let (revision, remote) = state
        .db
        .load_settings(&device.id)
        .await
        .map_err(internal)?
        .unwrap_or_else(|| (device.settings_rev, RemoteSettings::default()));
    let settings = settings_from_remote(remote);
    let snapshot = state.db.load_snapshot(&device.id).await.map_err(internal)?;
    let (title, body) = match snapshot {
        Some(snapshot) if snapshot.j.is_some() => alert_text(&snapshot, &settings),
        _ => (
            format!(
                "{} → {} · waiting for data",
                settings.fiat_a, settings.fiat_b
            ),
            "No live market data yet — the alert will look like this once quotes load.".to_string(),
        ),
    };

    let draft = PushDraft::test_alert(title, body, now);
    state
        .db
        .enqueue_push(&device.id, &draft)
        .await
        .map_err(internal)?;
    state.push_wake.notify_one();

    let _ = revision;
    Ok(Json(json!({
        "eventId": draft.id,
        "expiresInMs": MARKET_ALERT_TTL_MS,
    })))
}
