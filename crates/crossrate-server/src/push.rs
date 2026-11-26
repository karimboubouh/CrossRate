//! Push delivery: persistence-aware retries with stable event IDs.
//!
//! The dispatcher never generates a new ID on retry, and it expires market
//! alerts 60 seconds after observation so a stale opportunity is not announced.

use crate::db::Db;
use crate::types::{PendingPush, PushToken};
use crossrate_core::util::now_ms;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// Market alerts are only useful while the quoted books still exist.
pub const MARKET_ALERT_TTL_MS: i64 = 60_000;
/// Give up on a token that the provider rejected until the client refreshes it.
const MAX_BACKOFF_MS: i64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushError {
    /// Network/timeout/provider 5xx: retry while the event is unexpired.
    Transient(String),
    /// The provider rejected the token: disable it until the app registers a new one.
    InvalidToken(String),
    /// Configuration or payload error: retrying cannot help.
    Permanent(String),
}

#[async_trait::async_trait]
pub trait PushSender: Send + Sync {
    async fn send(&self, token: &PushToken, event: &PendingPush) -> Result<(), PushError>;
}

/// Placeholder used until APNs/FCM credentials are configured. It fails events
/// immediately so no queue builds up while delivery is unavailable.
pub struct DisabledSender;

#[async_trait::async_trait]
impl PushSender for DisabledSender {
    async fn send(&self, _token: &PushToken, _event: &PendingPush) -> Result<(), PushError> {
        Err(PushError::Permanent(
            "push provider is not configured".to_string(),
        ))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TickReport {
    pub sent: usize,
    pub retried: usize,
    pub failed: usize,
    pub expired: usize,
}

#[derive(Clone)]
pub struct Dispatcher {
    db: Db,
    sender: Arc<dyn PushSender>,
    wake: Arc<Notify>,
    tick_interval: Duration,
}

impl Dispatcher {
    pub fn new(db: Db, sender: Arc<dyn PushSender>, wake: Arc<Notify>) -> Self {
        Self {
            db,
            sender,
            wake,
            tick_interval: Duration::from_secs(2),
        }
    }

    pub fn with_tick_interval(mut self, interval: Duration) -> Self {
        self.tick_interval = interval;
        self
    }

    pub async fn run(self) {
        loop {
            if let Err(error) = self.tick().await {
                tracing::error!(error = %error, "push dispatcher tick failed");
            }
            tokio::select! {
                _ = tokio::time::sleep(self.tick_interval) => {}
                _ = self.wake.notified() => {}
            }
        }
    }

    /// Deliver every event that is due right now. Public so integration tests
    /// can drive delivery deterministically without the timer loop.
    pub async fn tick(&self) -> anyhow::Result<TickReport> {
        let now = now_ms();
        let events = self.db.due_push_events(now, 50).await?;
        let mut report = TickReport::default();

        for event in events {
            if event.device_revoked {
                self.db.fail_push(&event.id, "device revoked").await?;
                report.failed += 1;
                continue;
            }
            if now >= event.expires_at {
                self.db.expire_push(&event.id).await?;
                report.expired += 1;
                continue;
            }

            let Some(token) = event.token.as_ref() else {
                self.db
                    .fail_push(&event.id, "no push token registered")
                    .await?;
                report.failed += 1;
                continue;
            };
            if token.invalid {
                self.db
                    .fail_push(&event.id, "push token invalid until refreshed")
                    .await?;
                report.failed += 1;
                continue;
            }

            match self.sender.send(token, &event).await {
                Ok(()) => {
                    self.db.mark_push_sent(&event.id).await?;
                    report.sent += 1;
                }
                Err(PushError::Transient(error)) => {
                    let attempts = event.attempts.saturating_add(1);
                    let backoff = backoff_ms(attempts);
                    let next_attempt = now + backoff;
                    if next_attempt >= event.expires_at {
                        self.db.expire_push(&event.id).await?;
                        report.expired += 1;
                    } else {
                        self.db
                            .reschedule_push(&event.id, attempts, next_attempt, &error)
                            .await?;
                        report.retried += 1;
                    }
                }
                Err(PushError::InvalidToken(error)) => {
                    self.db.mark_push_token_invalid(&event.device_id).await?;
                    self.db
                        .fail_push(&event.id, &format!("invalid token: {error}"))
                        .await?;
                    report.failed += 1;
                }
                Err(PushError::Permanent(error)) => {
                    self.db.fail_push(&event.id, &error).await?;
                    report.failed += 1;
                }
            }
        }

        Ok(report)
    }
}

fn backoff_ms(attempts: u32) -> i64 {
    let shift = attempts.min(5);
    (1_000i64 << shift).min(MAX_BACKOFF_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_bounded() {
        assert_eq!(backoff_ms(0), 1_000);
        assert_eq!(backoff_ms(1), 2_000);
        assert_eq!(backoff_ms(5), 30_000);
        assert_eq!(backoff_ms(50), 30_000);
    }
}
