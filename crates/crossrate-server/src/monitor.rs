//! Per-device monitoring tasks and the upstream request gate.

use crate::db::{Db, RecordPollOutcome};
use crate::types::{MonitorHealth, PushDraft};
use crossrate_core::alert::alert_text_for;
use crossrate_core::history::History;
use crossrate_core::engine::{
    fetch_market, finish_poll_with_history, PollData,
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
    alive: Arc<AtomicBool>,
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

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Identity check so an exiting task can only remove its own registry slot
    /// and never a replacement started after it.
    fn same_task(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.alive, &other.alive)
    }

    async fn set_health(&self, update: impl FnOnce(&mut MonitorHealth)) {
        let mut health = self.health.write().await;
        update(&mut health);
    }
}

/// Marks a task dead even if it panics, so health/active-count never report a
/// handle whose task has gone away.
struct AliveGuard(Arc<AtomicBool>);

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[derive(Clone, Default)]
pub struct MonitorRegistry {
    inner: Arc<RwLock<HashMap<String, MonitorHandle>>>,
}

impl MonitorRegistry {
    /// Insert a handle atomically. A live handle that is being replaced is
    /// stopped so it cannot keep polling as an orphan.
    pub async fn insert(&self, device_id: String, handle: MonitorHandle) {
        let previous = self.inner.write().await.insert(device_id, handle);
        if let Some(previous) = previous {
            previous.stop();
        }
    }

    /// Notify a live monitor. A missing or exited task reports `false` so the
    /// caller can start a fresh one.
    pub async fn notify(&self, device_id: &str) -> bool {
        let handle = self.inner.read().await.get(device_id).cloned();
        match handle {
            Some(handle) if handle.is_alive() => {
                handle.notify();
                true
            }
            _ => false,
        }
    }

    pub async fn is_alive(&self, device_id: &str) -> bool {
        self.inner
            .read()
            .await
            .get(device_id)
            .is_some_and(MonitorHandle::is_alive)
    }

    /// Drop an exited handle so the next ensure starts a replacement. Only
    /// removes the entry if it is still dead under the write lock.
    pub async fn remove_dead(&self, device_id: &str) {
        let mut inner = self.inner.write().await;
        if inner.get(device_id).is_some_and(|handle| !handle.is_alive()) {
            inner.remove(device_id);
        }
    }

    /// Called by a task as it exits; removes only its own slot.
    pub async fn remove_if_same(&self, device_id: &str, handle: &MonitorHandle) {
        let mut inner = self.inner.write().await;
        if inner
            .get(device_id)
            .is_some_and(|current| current.same_task(handle))
        {
            inner.remove(device_id);
        }
    }

    pub async fn stop(&self, device_id: &str) {
        let handle = self.inner.read().await.get(device_id).cloned();
        if let Some(handle) = handle {
            handle.stop();
        }
    }

    pub async fn health(&self, device_id: &str) -> Option<MonitorHealth> {
        let handle = self.inner.read().await.get(device_id).cloned()?;
        if !handle.is_alive() {
            self.remove_dead(device_id).await;
            return None;
        }
        Some(handle.health().await)
    }

    pub async fn active_count(&self) -> usize {
        let mut inner = self.inner.write().await;
        inner.retain(|_, handle| handle.is_alive());
        inner.len()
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
    pub registry: MonitorRegistry,
}

/// Start an independent monitor task for one device. Polling, settings and
/// crossing state are keyed to that device only.
pub fn spawn(deps: MonitorDeps, device_id: String) -> MonitorHandle {
    let handle = MonitorHandle {
        notify: Arc::new(Notify::new()),
        stop: Arc::new(AtomicBool::new(false)),
        alive: Arc::new(AtomicBool::new(true)),
        health: Arc::new(RwLock::new(MonitorHealth::default())),
    };
    let task_handle = handle.clone();
    let alive = handle.alive.clone();
    let id = device_id.clone();
    tokio::spawn(async move {
        let _alive = AliveGuard(alive);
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
    // Rate history for the peak gate. Kept in memory per device: after a
    // restart the gate stays open (target only) until a day of history exists.
    let mut history = History::default();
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

        let previous = match deps.db.load_snapshot(&device_id).await {
            Ok(previous) => previous,
            Err(error) => {
                tracing::error!(device = %device_id, error = %error, "could not load snapshot");
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
        };
        let mut alert = match deps.db.load_alert_state(&device_id).await {
            Ok(alert) => alert,
            Err(error) => {
                tracing::error!(device = %device_id, error = %error, "could not load alert state");
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
        };
        let now = now_ms();
        let base_ms = settings.refresh_secs * 1_000;
        let interval_ms = if failures > 0 {
            base_ms.max((base_ms << failures.min(3)).min(120_000))
        } else {
            base_ms
        };
        let next_poll_ms = now + interval_ms as i64;

        let result = finish_poll_with_history(
            &settings,
            revision,
            data,
            now,
            next_poll_ms,
            previous.as_ref(),
            &mut alert,
            Some(&mut history),
        );

        // Persist the transition and its pending event together. Only a valid
        // registered token can receive it; otherwise keep state but queue none.
        let push = if result.fresh_alert && settings.alert_notification {
            match deps.db.load_push_token(&device_id).await {
                Ok(Some(token)) if !token.invalid => {
                    let (title, body) =
                        alert_text_for(&result.snapshot, &settings, result.improved);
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

        match deps
            .db
            .record_poll(&device_id, revision, &result.snapshot, &alert, push.as_ref())
            .await
        {
            Ok(RecordPollOutcome::Recorded) => {
                if push.is_some() {
                    deps.push_wake.notify_one();
                }
            }
            Ok(RecordPollOutcome::Superseded) => {
                // A concurrent save or revocation won the race. Nothing from
                // this result was written and no push was queued.
                tracing::info!(
                    device = %device_id,
                    "poll superseded by a settings change; discarding"
                );
                continue;
            }
            Err(error) => {
                tracing::error!(device = %device_id, error = %error, "could not persist poll");
            }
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

    // Remove this task's registry slot (and never a newer replacement's) so
    // health and active counts only describe live tasks. Mark dead first so a
    // concurrent ensure replaces this slot instead of trusting it.
    handle.alive.store(false, Ordering::SeqCst);
    deps.registry.remove_if_same(&device_id, &handle).await;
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
