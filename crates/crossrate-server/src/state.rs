//! Shared service state: database, monitors, upstream gate and caches.

use crate::db::Db;
use crate::monitor::{self, MarketSource, MonitorDeps, MonitorRegistry, UpstreamGate};
use crossrate_core::util::now_ms;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};

/// Cooldown between test pushes for one device.
pub const TEST_ALERT_COOLDOWN_MS: i64 = 30_000;
/// Payment-method discovery cache, matching the desktop app.
const PAY_CACHE_TTL_MS: i64 = 10 * 60 * 1_000;

pub struct AppState {
    pub db: Db,
    pub monitors: MonitorRegistry,
    pub gate: Arc<UpstreamGate>,
    pub push_wake: Arc<Notify>,
    pub market: Arc<dyn MarketSource>,
    pub http: reqwest::Client,
    pub pay_cache: Mutex<HashMap<String, (i64, Vec<String>)>>,
    pub test_alerts: Mutex<HashMap<String, i64>>,
    pub push_configured: bool,
    pub started_at: i64,
}

impl AppState {
    pub fn new(db: Db, market: Arc<dyn MarketSource>, push_configured: bool) -> Arc<Self> {
        Arc::new(Self {
            db,
            monitors: MonitorRegistry::default(),
            gate: Arc::new(UpstreamGate::new(
                crate::monitor::MAX_UPSTREAM_CONCURRENCY,
            )),
            push_wake: Arc::new(Notify::new()),
            market,
            http: crossrate_core::http::client(),
            pay_cache: Mutex::new(HashMap::new()),
            test_alerts: Mutex::new(HashMap::new()),
            push_configured,
            started_at: now_ms(),
        })
    }

    pub fn version() -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    pub async fn start_monitor(&self, device_id: &str) {
        let deps = MonitorDeps {
            db: self.db.clone(),
            market: self.market.clone(),
            gate: self.gate.clone(),
            push_wake: self.push_wake.clone(),
        };
        let handle = monitor::spawn(deps, device_id.to_string());
        self.monitors
            .insert(device_id.to_string(), handle)
            .await;
    }

    /// Start one task per active device. State is loaded from SQLite, so a
    /// restart resumes instead of re-arming alerts.
    pub async fn start_all_monitors(&self) -> anyhow::Result<usize> {
        let summaries = self.db.list_devices().await?;
        let mut started = 0;
        for device in summaries {
            if device.revoked_at.is_some() {
                continue;
            }
            self.start_monitor(&device.id).await;
            started += 1;
        }
        Ok(started)
    }

    pub async fn cached_pay_methods(&self, key: &str) -> Option<Vec<String>> {
        let cache = self.pay_cache.lock().await;
        cache.get(key).and_then(|(fetched_at, methods)| {
            (now_ms() - fetched_at < PAY_CACHE_TTL_MS).then(|| methods.clone())
        })
    }

    pub async fn store_pay_methods(&self, key: String, methods: Vec<String>) {
        self.pay_cache
            .lock()
            .await
            .insert(key, (now_ms(), methods));
    }
}
