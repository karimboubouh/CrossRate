//! Per-device monitoring tasks and the upstream request gate.

use crate::db::Db;
use crate::types::{MonitorHealth, PushDraft};
use crossrate_core::alert::alert_text;
use crossrate_core::engine::{
    fetch_market, finish_poll, AlertState, PollData,
};
use crossrate_core::fx::FxState;
use crossrate_core::model::Settings;
use crossrate_core::util::now_ms;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, RwLock, Semaphore};

/// Maximum concurrent upstream polls across every device monitor.
pub const MAX_UPSTREAM_CONCURRENCY: usize = 4;
/// Longest gate-level cooldown after provider throttling.
const MAX_RATE_LIMIT_BACKOFF_MS: i64 = 60_000;

#[async_trait::async_trait]
pub trait MarketSource: Send + Sync {
    async fn fetch(&self, settings: &Settings, fx: &FxState) -> PollData;
}

/// Production source: the shared core engine against Binance/FX.
pub struct LiveMarket {
    client: reqwest::Client,
}

impl LiveMarket {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }
}

#[async_trait::async_trait]
impl MarketSource for LiveMarket {
    async fn fetch(&self, settings: &Settings, fx: &FxState) -> PollData {
        fetch_market(&self.client, settings, fx).await
    }
}

#[derive(Debug, Default)]
struct GateState {
    failures: u32,
    backoff_until: i64,
}

/// Shares upstream concurrency and rate-limit cooldown between all monitors.
pub struct UpstreamGate {
    semaphore: Arc<Semaphore>,
    state: Mutex<GateState>,
}

impl UpstreamGate {
    pub fn new(max_concurrency: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrency.max(1))),
            state: Mutex::new(GateState::default()),
        }
    }

    /// Wait out any shared cooldown, then take a concurrency permit.
    pub async fn acquire(&self) -> OwnedSemaphorePermit {
        let wait_ms = {
            let state = self.state.lock().await;
            (state.backoff_until - now_ms()).max(0) as u64
        };
        if wait_ms > 0 {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        }
        self.semaphore
            .clone()
            .acquire_owned()
            .await
            .expect("upstream semaphore closed")
    }

    /// Provider throttling raises a shared cooldown. A clean poll clears it.
    pub async fn observe(&self, data: &PollData) {
        let rate_limited = data
            .buy
            .error
            .iter()
            .chain(data.sell.error.iter())
            .any(|error| is_rate_limit(error));
        let mut state = self.state.lock().await;
        if rate_limited {
            state.failures = state.failures.saturating_add(1);
            let backoff = (5_000i64 << state.failures.min(4)).min(MAX_RATE_LIMIT_BACKOFF_MS);
            state.backoff_until = now_ms() + backoff;
            tracing::warn!(
                failures = state.failures,
                backoff_ms = backoff,
                "upstream throttled; sharing cooldown across monitors"
            );
        } else if !data.failed() {
            state.failures = 0;
            state.backoff_until = 0;
        }
    }

    pub async fn backoff_until(&self) -> i64 {
        self.state.lock().await.backoff_until
    }
}

fn is_rate_limit(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("rate limit")
        || lower.contains("http 429")
        || lower.contains("http 418")
        || lower.contains("throttl")
}

#[derive(Clone)]
pub struct MonitorHandle {
    pub notify: Arc<Notify>,
    stop: Arc<AtomicBool>,
    health: Arc<RwLock<MonitorHealth>>,
}

impl MonitorHandle {
    pub async fn health(&self) -> MonitorHealth {
        self.health.read().await.clone()
    }

    pub fn notify(&self) {
        self.notify.notify_one();
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    async fn set_health(&self, update: impl FnOnce(&mut MonitorHealth)) {
        let mut health = self.health.write().await;
        update(&mut health);
    }
}

#[derive(Clone, Default)]
pub struct MonitorRegistry {
    inner: Arc<RwLock<HashMap<String, MonitorHandle>>>,
}

impl MonitorRegistry {
    pub async fn insert(&self, device_id: String, handle: MonitorHandle) {
        self.inner.write().await.insert(device_id, handle);
    }

    pub async fn notify(&self, device_id: &str) -> bool {
        let inner = self.inner.read().await;
        match inner.get(device_id) {
            Some(handle) => {
                handle.notify();
                true
            }
            None => false,
        }
    }

    pub async fn stop(&self, device_id: &str) {
        let inner = self.inner.read().await;
        if let Some(handle) = inner.get(device_id) {
            handle.stop();
        }
    }

    pub async fn health(&self, device_id: &str) -> Option<MonitorHealth> {
        let handle = self.inner.read().await.get(device_id).cloned()?;
        Some(handle.health().await)
    }

    pub async fn active_count(&self) -> usize {
        self.inner.read().await.len()
    }

    pub async fn stop_all(&self) {
        for handle in self.inner.read().await.values() {
            handle.stop();
        }
    }
}

#[derive(Clone)]
pub struct MonitorDeps {
    pub db: Db,
    pub market: Arc<dyn MarketSource>,
    pub gate: Arc<UpstreamGate>,
    pub push_wake: Arc<Notify>,
}

/// Start an independent monitor task for one device. Polling, settings and
/// crossing state are keyed to that device only.
pub fn spawn(deps: MonitorDeps, device_id: String) -> MonitorHandle {
    let handle = MonitorHandle {
        notify: Arc::new(Notify::new()),
        stop: Arc::new(AtomicBool::new(false)),
        health: Arc::new(RwLock::new(MonitorHealth::default())),
    };
    let task_handle = handle.clone();
    let id = device_id.clone();
    tokio::spawn(async move {
        run(deps, id, task_handle).await;
    });
    handle
}

fn stagger_for(device_id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    device_id.hash(&mut hasher);
    hasher.finish() % 3_000
}

async fn run(deps: MonitorDeps, device_id: String, handle: MonitorHandle) {
    let mut fx = FxState::default();
    let mut last_key: Option<(String, String, Option<f64>)> = None;
    let mut failures: u32 = 0;
    let mut first = true;

    loop {
        if handle.stopped() {
            handle.set_health(|health| health.state = "stopped".into()).await;
            break;
        }

        let device = match deps.db.device(&device_id).await {
            Ok(Some(device)) => device,
            Ok(None) => break,
            Err(error) => {
                tracing::error!(device = %device_id, error = %error, "could not load device");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        if device.revoked_at.is_some() {
            handle.set_health(|health| health.state = "revoked".into()).await;
            break;
        }

        let (revision, remote) = match deps.db.load_settings(&device_id).await {
            Ok(Some(value)) => value,
            Ok(None) => (
                device.settings_rev,
                crossrate_core::model::RemoteSettings::default(),
            ),
            Err(error) => {
                tracing::error!(device = %device_id, error = %error, "could not load settings");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        let settings = remote.apply_to(&Settings::default());
        handle
            .set_health(|health| {
                health.revision = revision;
                health.state = "polling".into();
            })
            .await;

        // A pair or manual-mid change invalidates the in-memory FX cache exactly
        // as it does in the desktop host.
        let key = (
            settings.fiat_a.clone(),
            settings.fiat_b.clone(),
            settings.mid_override,
        );
        if last_key.as_ref().is_some_and(|previous| previous != &key) {
            fx = FxState::default();
        }
        last_key = Some(key);

        if first {
            first = false;
            let stagger = stagger_for(&device_id);
            if stagger > 0 {
                tokio::time::sleep(Duration::from_millis(stagger)).await;
            }
        }

        let started = now_ms();
        let permit = deps.gate.acquire().await;
        let data = deps.market.fetch(&settings, &fx).await;
        let failed = data.failed();
        fx = data.fx.clone();
        deps.gate.observe(&data).await;
        drop(permit);

        // Settings saved while this poll was in flight belong to a different
        // configuration: discard the result and poll again.
        match deps.db.settings_revision(&device_id).await {
            Ok(Some(current)) if current != revision => {
                tracing::info!(device = %device_id, "settings changed during poll; discarding");
                continue;
            }
            Ok(None) => break,
            Err(error) => {
                tracing::error!(device = %device_id, error = %error, "could not re-read revision");
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            _ => {}
        }

        let previous = deps.db.load_snapshot(&device_id).await.ok().flatten();
        let mut alert = deps
            .db
            .load_alert_state(&device_id)
            .await
            .unwrap_or_else(|_| AlertState::default());
        let now = now_ms();
        let base_ms = settings.refresh_secs * 1_000;
        let interval_ms = if failures > 0 {
            base_ms.max((base_ms << failures.min(3)).min(120_000))
        } else {
            base_ms
        };
        let next_poll_ms = now + interval_ms as i64;

        let result = finish_poll(
            &settings,
            revision,
            data,
            now,
            next_poll_ms,
            previous.as_ref(),
            &mut alert,
        );

        // Persist the transition and its pending event together. Only a valid
        // registered token can receive it; otherwise keep state but queue none.
        let push = if result.fresh_alert && settings.alert_notification {
            match deps.db.load_push_token(&device_id).await {
                Ok(Some(token)) if !token.invalid => {
                    let (title, body) = alert_text(&result.snapshot, &settings);
                    tracing::info!(
                        device = %device_id,
                        title = %title,
                        body = %body,
                        "alert crossing"
                    );
                    Some(PushDraft::market_alert(title, body, result.snapshot.ts))
                }
                _ => None,
            }
        } else {
            None
        };

        if let Err(error) = deps
            .db
            .record_poll(&device_id, revision, &result.snapshot, &alert, push.as_ref())
            .await
        {
            tracing::error!(device = %device_id, error = %error, "could not persist poll");
        }
        if push.is_some() {
            deps.push_wake.notify_one();
        }

        if failed {
            failures = failures.saturating_add(1);
        } else {
            failures = 0;
        }

        handle
            .set_health(|health| {
                health.last_poll_ms = Some(now);
                health.state = if failed { "error".into() } else { "ok".into() };
                health.last_error = result.snapshot.error.clone();
                health.stale = result.snapshot.stale;
                health.next_poll_ms = Some(next_poll_ms);
                if !failed {
                    health.last_success_ms = Some(now);
                }
            })
            .await;

        let elapsed = (now_ms() - started).max(0) as u64;
        let sleep_ms = (interval_ms as u64).saturating_sub(elapsed).max(1_200);
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
            _ = handle.notify.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_provider_throttling() {
        assert!(is_rate_limit("Binance is rate limiting this app"));
        assert!(is_rate_limit("Binance P2P returned HTTP 429"));
        assert!(is_rate_limit("HTTP 418"));
        assert!(!is_rate_limit("could not connect"));
    }
}
