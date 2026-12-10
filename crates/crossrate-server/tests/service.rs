//! Service-level tests: authentication isolation, persistence, restart
//! behaviour, push retry/expiry and the settings protocol.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use crossrate_core::engine::{finish_poll, AlertState, PollData};
use crossrate_core::fx::FxState;
use crossrate_core::model::{LegSide, LegView, Offer, RemoteSettings, Settings};
use crossrate_core::util::now_ms;
use crossrate_server::api;
use crossrate_server::db::{self, Db};
use crossrate_server::monitor::MarketSource;
use crossrate_server::push::{Dispatcher, PushError, PushSender};
use crossrate_server::state::AppState;
use crossrate_server::types::{PushDraft, PushToken, SaveSettingsResult};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::sync::Mutex;
use tower::ServiceExt;

struct Fixture {
    _dir: TempDir,
    db: Db,
    path: String,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("service.db").to_string_lossy().to_string();
        let db = Db::open(&path).await.unwrap();
        Self {
            _dir: dir,
            db,
            path,
        }
    }

    async fn reopen(&self) -> Db {
        Db::open(&self.path).await.unwrap()
    }
}

struct FakeMarket {
    crossing: bool,
}

#[async_trait::async_trait]
impl MarketSource for FakeMarket {
    async fn fetch(&self, settings: &Settings, _fx: &FxState) -> PollData {
        poll_data(settings, self.crossing)
    }
}

fn offer(user: &str, price: f64) -> Offer {
    Offer {
        adv_no: format!("adv-{user}"),
        user_no: user.to_string(),
        nickname: user.to_string(),
        user_type: "merchant".to_string(),
        user_identity: "MASS_MERCHANT".to_string(),
        completion_rate: 0.99,
        positive_rate: 0.98,
        month_orders: 500,
        active_secs: 30,
        price,
        min_amount: 1_000.0,
        max_amount: 100_000.0,
        available_usdt: 100_000.0,
        pay_types: vec!["BANK".to_string()],
        pay_time_limit: 15,
        is_favorite: false,
        suspicious: false,
    }
}

fn leg(side: LegSide, fiat: &str, price: f64) -> LegView {
    // Two ads a hair apart, so a crossing survives losing either one (the
    // default alert skips opportunities that rest on a single ad).
    let (name, backup, backup_price) = if side == LegSide::Buy {
        ("buyer", "buyer-2", price * 1.001)
    } else {
        ("seller", "seller-2", price * 0.999)
    };
    let offer = offer(name, price);
    LegView {
        side,
        fiat: fiat.to_string(),
        best: Some(offer.clone()),
        offers: vec![offer, self::offer(backup, backup_price)],
        fetched: 2,
        passed: 2,
        total: 2,
        error: None,
        pay_methods: vec!["BANK".to_string()],
    }
}

fn poll_data(settings: &Settings, crossing: bool) -> PollData {
    let (buy_price, sell_price) = if crossing {
        (3.69, 10.85) // 2.94 > the default threshold
    } else {
        (3.90, 10.20) // 2.62 < the default threshold
    };
    PollData {
        fx: FxState::default(),
        buy: leg(LegSide::Buy, &settings.fiat_a, buy_price),
        sell: leg(LegSide::Sell, &settings.fiat_b, sell_price),
        mid: Some(2.726),
        mid_source: "manual".to_string(),
        mid_age: 0,
    }
}

fn app(state: Arc<AppState>) -> Router {
    api::router(state)
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

async fn wait_for_snapshot(db: &Db, device_id: &str, previous_ts: i64) -> crossrate_core::model::Snapshot {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(snapshot) = db.load_snapshot(device_id).await.unwrap() {
            if snapshot.ts > previous_ts {
                return snapshot;
            }
        }
        if Instant::now() > deadline {
            panic!("monitor did not produce a snapshot for {device_id}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn push_count(db: &Db, device_id: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM push_events WHERE device_id = ?")
        .bind(device_id)
        .fetch_one(db.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn two_devices_keep_independent_configurations_and_monitors() {
    let fixture = Fixture::new().await;
    let (a, token_a) = fixture.db.create_device("phone-a").await.unwrap();
    let (b, token_b) = fixture.db.create_device("phone-b").await.unwrap();

    let settings_b = RemoteSettings {
        fiat_b: "USD".to_string(),
        threshold: 2.5,
        refresh_secs: 30,
        ..RemoteSettings::default()
    };
    // Save before starting the monitors so no default-pair poll can race.
    fixture
        .db
        .save_settings(&b.id, 1, &settings_b)
        .await
        .unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    state.start_monitor(&a.id).await;
    state.start_monitor(&b.id).await;

    let app = app(state.clone());
    let settings_b_update = RemoteSettings {
        refresh_secs: 45,
        ..settings_b
    };
    let (status, body) = call(
        &app,
        Method::PUT,
        "/v1/settings",
        Some(&token_b),
        Some(json!({ "revision": 2, "settings": settings_b_update })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["revision"], 3);

    let snapshot_a = wait_for_snapshot(&fixture.db, &a.id, 0).await;
    let snapshot_b = wait_for_snapshot(&fixture.db, &b.id, 0).await;
    assert_eq!(snapshot_a.fiat_b, "MAD");
    assert_eq!(snapshot_b.fiat_b, "USD");
    assert!(snapshot_b.j.is_some());

    let (status, body) = call(&app, Method::GET, "/v1/settings", Some(&token_a), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["settings"]["fiatB"], "MAD");
    assert_eq!(body["revision"], 1);

    let (status, body) = call(&app, Method::GET, "/v1/settings", Some(&token_b), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["settings"]["fiatB"], "USD");
    assert_eq!(body["revision"], 3);

    state.monitors.stop_all().await;
}

#[tokio::test]
async fn invalid_and_revoked_tokens_are_rejected() {
    let fixture = Fixture::new().await;
    let (device, token) = fixture.db.create_device("phone").await.unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    let app = app(state);

    let (status, _) = call(&app, Method::GET, "/v1/settings", Some("cr_wrong"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = call(&app, Method::GET, "/v1/settings", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    assert!(fixture.db.revoke_device(&device.id).await.unwrap());

    let (status, _) = call(&app, Method::GET, "/v1/settings", Some(&token), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = call(&app, Method::GET, "/v1/snapshot", Some(&token), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn restart_preserves_state_without_re_alerting() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    fixture
        .db
        .save_push_token(&device.id, "push-token", "android", None)
        .await
        .unwrap();

    // Simulate a previously delivered crossing before the restart.
    let remote = RemoteSettings::default();
    let settings = db::settings_from_remote(remote);
    let data = poll_data(&settings, true);
    let mut alert = AlertState::default();
    let now = now_ms() - 10_000;
    let result = finish_poll(&settings, 1, data, now, now + 15_000, None, &mut alert);
    assert!(result.fresh_alert);
    fixture
        .db
        .record_poll(&device.id, 1, &result.snapshot, &alert, None)
        .await
        .unwrap();
    assert_eq!(alert.count, 1);

    // Restart: a new Db handle and a fresh monitor, as after a process restart.
    let reopened = fixture.reopen().await;
    assert_eq!(reopened.load_alert_state(&device.id).await.unwrap().count, 1);
    let state = AppState::new(
        reopened.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    state.start_monitor(&device.id).await;

    let snapshot = wait_for_snapshot(&reopened, &device.id, now).await;
    assert_eq!(snapshot.alert_active, true);
    assert_eq!(snapshot.alert_count, 1, "restart must not create a new crossing");
    assert_eq!(
        push_count(&reopened, &device.id).await,
        0,
        "no new push event for an already-notified crossing"
    );

    state.monitors.stop_all().await;
}

#[tokio::test]
async fn settings_use_revision_preconditions_and_pair_change_resets_market() {
    let fixture = Fixture::new().await;
    let (device, token) = fixture.db.create_device("phone").await.unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    let app = app(state);

    // Seed a snapshot and an active crossing for the old pair.
    let settings = db::settings_from_remote(RemoteSettings::default());
    let data = poll_data(&settings, true);
    let mut alert = AlertState::default();
    let now = now_ms();
    let result = finish_poll(&settings, 1, data, now, now + 15_000, None, &mut alert);
    fixture
        .db
        .record_poll(&device.id, 1, &result.snapshot, &alert, None)
        .await
        .unwrap();
    assert!(fixture.db.load_snapshot(&device.id).await.unwrap().is_some());

    let changed = RemoteSettings {
        fiat_b: "USD".to_string(),
        ..RemoteSettings::default()
    };
    let (status, body) = call(
        &app,
        Method::PUT,
        "/v1/settings",
        Some(&token),
        Some(json!({ "revision": 1, "settings": changed })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["revision"], 2);

    let snapshot = fixture.db.load_snapshot(&device.id).await.unwrap();
    assert!(snapshot.is_none(), "pair change must drop the old market");
    let alert = fixture.db.load_alert_state(&device.id).await.unwrap();
    assert!(!alert.active, "pair change must invalidate the crossing");
    assert!(alert.since.is_none());

    // A stale revision is rejected instead of overwriting.
    let (status, body) = call(
        &app,
        Method::PUT,
        "/v1/settings",
        Some(&token),
        Some(json!({ "revision": 1, "settings": changed })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["revision"], 2);
    assert_eq!(body["error"]["code"], "revision_conflict");

    // Missing revision is refused.
    let (status, _) = call(
        &app,
        Method::PUT,
        "/v1/settings",
        Some(&token),
        Some(json!({ "settings": changed })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

struct ScriptedSender {
    script: Mutex<Vec<Result<(), PushError>>>,
    calls: AtomicUsize,
    sent_ids: Mutex<Vec<String>>,
}

impl ScriptedSender {
    fn new(script: Vec<Result<(), PushError>>) -> Self {
        Self {
            script: Mutex::new(script),
            calls: AtomicUsize::new(0),
            sent_ids: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl PushSender for ScriptedSender {
    async fn send(&self, _token: &PushToken, event: &crossrate_server::types::PendingPush) -> Result<(), PushError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.sent_ids.lock().await.push(event.id.clone());
        let mut script = self.script.lock().await;
        if script.is_empty() {
            Ok(())
        } else {
            script.remove(0)
        }
    }
}

#[tokio::test]
async fn push_retries_keep_the_same_event_id_then_succeed() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    fixture
        .db
        .save_push_token(&device.id, "push-token", "android", None)
        .await
        .unwrap();

    let now = now_ms();
    let draft = PushDraft::market_alert("AED → MAD".into(), "body".into(), now);
    fixture.db.enqueue_push(&device.id, &draft).await.unwrap();

    let sender = Arc::new(ScriptedSender::new(vec![Err(PushError::Transient(
        "timeout".into(),
    ))]));
    let dispatcher = Dispatcher::new(
        fixture.db.clone(),
        sender.clone(),
        Arc::new(tokio::sync::Notify::new()),
    );

    let report = dispatcher.tick().await.unwrap();
    assert_eq!(report.retried, 1);
    assert_eq!(sender.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture.db.push_event_status(&draft.id).await.unwrap(),
        Some(("pending".to_string(), 1, Some("timeout".to_string())))
    );

    // Make the retry due now (the real backoff is one second).
    sqlx::query("UPDATE push_events SET next_attempt_at = 0 WHERE id = ?")
        .bind(&draft.id)
        .execute(fixture.db.pool())
        .await
        .unwrap();

    let report = dispatcher.tick().await.unwrap();
    assert_eq!(report.sent, 1);
    assert_eq!(sender.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        sender.sent_ids.lock().await.clone(),
        vec![draft.id.clone(), draft.id.clone()],
        "retries must reuse the stable event ID"
    );
    assert_eq!(
        fixture.db.push_event_status(&draft.id).await.unwrap().unwrap().0,
        "sent"
    );
}

#[tokio::test]
async fn expired_market_alert_is_not_delivered() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    fixture
        .db
        .save_push_token(&device.id, "push-token", "android", None)
        .await
        .unwrap();

    let mut draft = PushDraft::market_alert("old".into(), "old".into(), now_ms() - 61_000);
    draft.expires_at = now_ms() - 1_000;
    fixture.db.enqueue_push(&device.id, &draft).await.unwrap();

    let sender = Arc::new(ScriptedSender::new(vec![]));
    let dispatcher = Dispatcher::new(
        fixture.db.clone(),
        sender.clone(),
        Arc::new(tokio::sync::Notify::new()),
    );
    let report = dispatcher.tick().await.unwrap();
    assert_eq!(report.expired, 1);
    assert_eq!(sender.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        fixture.db.push_event_status(&draft.id).await.unwrap().unwrap().0,
        "expired"
    );
}

#[tokio::test]
async fn invalid_token_is_disabled_until_refreshed() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    fixture
        .db
        .save_push_token(&device.id, "bad-token", "ios", Some("sandbox"))
        .await
        .unwrap();

    let first = PushDraft::market_alert("first".into(), "first".into(), now_ms());
    fixture.db.enqueue_push(&device.id, &first).await.unwrap();

    let sender = Arc::new(ScriptedSender::new(vec![Err(PushError::InvalidToken(
        "Unregistered".into(),
    ))]));
    let dispatcher = Dispatcher::new(
        fixture.db.clone(),
        sender.clone(),
        Arc::new(tokio::sync::Notify::new()),
    );
    dispatcher.tick().await.unwrap();
    assert_eq!(
        fixture.db.load_push_token(&device.id).await.unwrap().unwrap().invalid,
        true
    );

    let second = PushDraft::market_alert("second".into(), "second".into(), now_ms());
    fixture.db.enqueue_push(&device.id, &second).await.unwrap();
    dispatcher.tick().await.unwrap();
    assert_eq!(
        sender.calls.load(Ordering::SeqCst),
        1,
        "disabled token must not be retried"
    );
    assert_eq!(
        fixture.db.push_event_status(&second.id).await.unwrap().unwrap().0,
        "failed"
    );

    // Registering a fresh token clears the invalid flag.
    fixture
        .db
        .save_push_token(&device.id, "good-token", "ios", Some("sandbox"))
        .await
        .unwrap();
    assert!(!fixture.db.load_push_token(&device.id).await.unwrap().unwrap().invalid);
}

#[tokio::test]
async fn test_alert_requires_a_token_and_is_rate_limited() {
    let fixture = Fixture::new().await;
    let (device, token) = fixture.db.create_device("phone").await.unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    let app = app(state);

    let (status, body) = call(&app, Method::POST, "/v1/test-alert", Some(&token), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    fixture
        .db
        .save_push_token(&device.id, "push-token", "android", None)
        .await
        .unwrap();
    let (status, body) = call(&app, Method::POST, "/v1/test-alert", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["eventId"].as_str().unwrap().starts_with("evt_"));

    let (status, body) = call(&app, Method::POST, "/v1/test-alert", Some(&token), None).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body["error"]["code"] == "rate_limited");
}

#[tokio::test]
async fn push_token_registration_validates_platform_and_environment() {
    let fixture = Fixture::new().await;
    let (device, token) = fixture.db.create_device("phone").await.unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        true,
    );
    let app = app(state);

    let (status, _) = call(
        &app,
        Method::PUT,
        "/v1/push-token",
        Some(&token),
        Some(json!({ "token": "apns-token", "platform": "ios" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "APNs env is required");

    let (status, _) = call(
        &app,
        Method::PUT,
        "/v1/push-token",
        Some(&token),
        Some(json!({
            "token": "apns-token",
            "platform": "ios",
            "apnsEnvironment": "production"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let stored = fixture.db.load_push_token(&device.id).await.unwrap().unwrap();
    assert_eq!(stored.platform, "ios");
    assert_eq!(stored.apns_environment.as_deref(), Some("production"));
    assert!(!stored.invalid);

    let (status, body) = call(&app, Method::POST, "/v1/test-alert", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let event_id = body["eventId"].as_str().unwrap().to_string();

    let due = fixture
        .db
        .due_push_events(now_ms() + 1_000, 10)
        .await
        .unwrap();
    let event = due.iter().find(|event| event.id == event_id).unwrap();
    assert_eq!(event.kind, "test_alert");
    assert_eq!(event.token.as_ref().unwrap().platform, "ios");
    assert_eq!(
        event.token.as_ref().unwrap().apns_environment.as_deref(),
        Some("production")
    );
}

#[tokio::test]
async fn health_is_public_and_contains_no_private_data() {
    let fixture = Fixture::new().await;
    let (_device, _token) = fixture.db.create_device("secret-label").await.unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    let app = app(state);
    let (status, body) = call(&app, Method::GET, "/healthz", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["devices"], 1);
    assert_eq!(body["pushConfigured"], false);
    let text = body.to_string();
    assert!(!text.contains("secret-label"));
    assert!(!text.contains("cr_"));
}

#[tokio::test]
async fn monitor_health_reports_freshness_and_errors() {
    let fixture = Fixture::new().await;
    let (device, token) = fixture.db.create_device("phone").await.unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    state.start_monitor(&device.id).await;
    let app = app(state.clone());

    wait_for_snapshot(&fixture.db, &device.id, 0).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (status, body) = call(&app, Method::GET, "/v1/snapshot", Some(&token), None).await;
        assert_eq!(status, StatusCode::OK);
        if body["health"]["state"] == "ok" {
            assert_eq!(body["health"]["revision"], 1);
            assert_eq!(body["health"]["stale"], false);
            assert!(body["health"]["lastSuccessMs"].as_i64().is_some());
            assert!(body["snapshot"]["alertActive"].as_bool().unwrap());
            break;
        }
        if Instant::now() > deadline {
            panic!("monitor health never reached ok: {body}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    state.monitors.stop_all().await;
}

#[tokio::test]
async fn revoked_device_stops_its_monitor_and_queued_events() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    fixture
        .db
        .save_push_token(&device.id, "push-token", "android", None)
        .await
        .unwrap();
    let draft = PushDraft::market_alert("a".into(), "b".into(), now_ms());
    fixture.db.enqueue_push(&device.id, &draft).await.unwrap();

    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    state.start_monitor(&device.id).await;
    wait_for_snapshot(&fixture.db, &device.id, 0).await;

    assert!(fixture.db.revoke_device(&device.id).await.unwrap());
    state.monitors.stop(&device.id).await;

    assert_eq!(
        fixture.db.push_event_status(&draft.id).await.unwrap().unwrap().0,
        "failed"
    );

    let dispatcher = Dispatcher::new(
        fixture.db.clone(),
        Arc::new(ScriptedSender::new(vec![])),
        Arc::new(tokio::sync::Notify::new()),
    );
    let report = dispatcher.tick().await.unwrap();
    assert_eq!(report.sent, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_settings_saves_serialize_to_one_update_and_one_conflict() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();

    let first = RemoteSettings {
        refresh_secs: 20,
        ..RemoteSettings::default()
    };
    let second = RemoteSettings {
        refresh_secs: 40,
        ..RemoteSettings::default()
    };
    let db_a = fixture.db.clone();
    let db_b = fixture.db.clone();
    let id_a = device.id.clone();
    let id_b = device.id.clone();
    let (a, b) = tokio::join!(
        async move { db_a.save_settings(&id_a, 1, &first).await.unwrap() },
        async move { db_b.save_settings(&id_b, 1, &second).await.unwrap() },
    );

    let mut results = [a, b];
    results.sort_by_key(|result| match result {
        SaveSettingsResult::Updated(revision) => (0, *revision),
        SaveSettingsResult::Conflict(revision) => (1, *revision),
        SaveSettingsResult::Revoked => (2, 0),
    });
    assert!(matches!(results[0], SaveSettingsResult::Updated(2)));
    assert!(
        matches!(results[1], SaveSettingsResult::Conflict(2)),
        "the losing save must report the new revision, got {:?}",
        results[1]
    );
    assert_eq!(
        fixture.db.settings_revision(&device.id).await.unwrap(),
        Some(2)
    );
}

#[tokio::test]
async fn superseded_poll_cannot_resurrect_snapshot_alert_or_push() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    fixture
        .db
        .save_push_token(&device.id, "push-token", "android", None)
        .await
        .unwrap();

    let settings = db::settings_from_remote(RemoteSettings::default());
    let data = poll_data(&settings, true);
    let mut alert = AlertState::default();
    let now = now_ms();
    let result = finish_poll(&settings, 1, data, now, now + 15_000, None, &mut alert);
    assert_eq!(
        fixture
            .db
            .record_poll(&device.id, 1, &result.snapshot, &alert, None)
            .await
            .unwrap(),
        db::RecordPollOutcome::Recorded
    );
    assert!(fixture.db.load_snapshot(&device.id).await.unwrap().is_some());

    // The user changes pair while a poll (revision 1) is still in flight.
    let changed = RemoteSettings {
        fiat_b: "USD".to_string(),
        ..RemoteSettings::default()
    };
    assert_eq!(
        fixture
            .db
            .save_settings(&device.id, 1, &changed)
            .await
            .unwrap(),
        SaveSettingsResult::Updated(2)
    );
    assert!(fixture.db.load_snapshot(&device.id).await.unwrap().is_none());

    // That stale result must be discarded atomically: no snapshot, no alert
    // resurrection and no queued push for the old pair.
    let draft = PushDraft::market_alert("old pair".into(), "old pair".into(), now);
    assert_eq!(
        fixture
            .db
            .record_poll(&device.id, 1, &result.snapshot, &alert, Some(&draft))
            .await
            .unwrap(),
        db::RecordPollOutcome::Superseded
    );
    assert!(fixture.db.load_snapshot(&device.id).await.unwrap().is_none());
    let alert_after = fixture.db.load_alert_state(&device.id).await.unwrap();
    assert!(!alert_after.active);
    assert!(alert_after.since.is_none());
    assert_eq!(push_count(&fixture.db, &device.id).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starting_the_same_monitor_twice_keeps_one_task() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );

    let first = state.clone();
    let second = state.clone();
    let id_a = device.id.clone();
    let id_b = device.id.clone();
    tokio::join!(
        async move { first.start_monitor(&id_a).await },
        async move { second.start_monitor(&id_b).await },
    );

    assert_eq!(state.monitors.active_count().await, 1);
    // Re-running the startup scan must not spawn a second task.
    assert_eq!(state.start_all_monitors().await.unwrap(), 0);
    assert_eq!(state.monitors.active_count().await, 1);
    state.monitors.stop_all().await;
}

#[tokio::test]
async fn stopped_monitor_is_removed_from_the_registry_and_can_restart() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    state.start_monitor(&device.id).await;
    wait_for_snapshot(&fixture.db, &device.id, 0).await;
    assert_eq!(state.monitors.active_count().await, 1);
    assert!(state.monitors.health(&device.id).await.is_some());

    state.monitors.stop(&device.id).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if state.monitors.active_count().await == 0 {
            break;
        }
        if Instant::now() > deadline {
            panic!("stopped monitor was not removed from the registry");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(state.monitors.health(&device.id).await.is_none());

    // A dead slot is replaced, not duplicated.
    state.start_monitor(&device.id).await;
    assert_eq!(state.monitors.active_count().await, 1);
    state.monitors.stop_all().await;
}

#[tokio::test]
async fn start_all_monitors_is_idempotent_and_picks_up_new_devices() {
    let fixture = Fixture::new().await;
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    assert_eq!(state.start_all_monitors().await.unwrap(), 0);

    let (device, _token) = fixture.db.create_device("late-phone").await.unwrap();
    assert_eq!(state.start_all_monitors().await.unwrap(), 1);
    assert_eq!(state.start_all_monitors().await.unwrap(), 0);
    assert_eq!(state.monitors.active_count().await, 1);
    assert!(state.monitors.health(&device.id).await.is_some());
    state.monitors.stop_all().await;
}

#[tokio::test]
async fn settings_snapshot_and_refresh_paths_ensure_new_device_monitors() {
    let fixture = Fixture::new().await;
    let state = AppState::new(
        fixture.db.clone(),
        Arc::new(FakeMarket { crossing: true }),
        false,
    );
    let (_settings_device, settings_token) = fixture.db.create_device("settings").await.unwrap();
    let (_snapshot_device, snapshot_token) = fixture.db.create_device("snapshot").await.unwrap();
    let (_refresh_device, refresh_token) = fixture.db.create_device("refresh").await.unwrap();
    let app = app(state.clone());

    let (status, _) = call(
        &app,
        Method::GET,
        "/v1/settings",
        Some(&settings_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        Method::GET,
        "/v1/snapshot",
        Some(&snapshot_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, Method::POST, "/v1/refresh", Some(&refresh_token), None).await;
    assert_eq!(status, StatusCode::OK);

    // Could be observed between spawn and first poll; the registry entry exists
    // immediately, so all three devices are active.
    assert_eq!(state.monitors.active_count().await, 3);
    state.monitors.stop_all().await;
}

#[tokio::test]
async fn pair_change_and_disabled_notifications_fail_queued_push_events() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    fixture
        .db
        .save_push_token(&device.id, "push-token", "android", None)
        .await
        .unwrap();

    let first = PushDraft::market_alert("old pair".into(), "old pair".into(), now_ms());
    fixture.db.enqueue_push(&device.id, &first).await.unwrap();
    let changed = RemoteSettings {
        fiat_b: "USD".to_string(),
        ..RemoteSettings::default()
    };
    assert_eq!(
        fixture
            .db
            .save_settings(&device.id, 1, &changed)
            .await
            .unwrap(),
        SaveSettingsResult::Updated(2)
    );
    assert_eq!(
        fixture
            .db
            .push_event_status(&first.id)
            .await
            .unwrap()
            .unwrap()
            .0,
        "failed",
        "a pair change must cancel the old-pair alert"
    );

    let second = PushDraft::market_alert("disabled".into(), "disabled".into(), now_ms());
    fixture.db.enqueue_push(&device.id, &second).await.unwrap();
    let quiet = RemoteSettings {
        alert_notification: false,
        ..changed
    };
    assert_eq!(
        fixture
            .db
            .save_settings(&device.id, 2, &quiet)
            .await
            .unwrap(),
        SaveSettingsResult::Updated(3)
    );
    assert_eq!(
        fixture
            .db
            .push_event_status(&second.id)
            .await
            .unwrap()
            .unwrap()
            .0,
        "failed",
        "turning notifications off must cancel queued alerts"
    );
}

#[tokio::test]
async fn terminal_push_statuses_are_not_rewritten() {
    let fixture = Fixture::new().await;
    let (device, _token) = fixture.db.create_device("phone").await.unwrap();
    fixture
        .db
        .save_push_token(&device.id, "push-token", "android", None)
        .await
        .unwrap();

    let draft = PushDraft::market_alert("revoked".into(), "revoked".into(), now_ms());
    fixture.db.enqueue_push(&device.id, &draft).await.unwrap();
    assert!(fixture.db.revoke_device(&device.id).await.unwrap());
    assert_eq!(
        fixture
            .db
            .push_event_status(&draft.id)
            .await
            .unwrap()
            .unwrap()
            .0,
        "failed"
    );

    // A late successful delivery must not rewrite a revoked event as sent.
    fixture.db.mark_push_sent(&draft.id).await.unwrap();
    assert_eq!(
        fixture
            .db
            .push_event_status(&draft.id)
            .await
            .unwrap()
            .unwrap()
            .0,
        "failed"
    );
}
