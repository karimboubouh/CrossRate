//! SQLite persistence for devices, monitor state and push events.

use crate::token;
use crate::types::{
    Device, DeviceSummary, PendingPush, PushDraft, PushToken, SaveSettingsResult,
};
use crossrate_core::engine::AlertState;
use crossrate_core::model::{RemoteSettings, Settings, Snapshot};
use crossrate_core::util::now_ms;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};
use std::str::FromStr;
use std::time::Duration;

#[derive(Clone)]
pub struct Db {
    pool: SqlitePool,
}

type DbResult<T> = Result<T, sqlx::Error>;

/// Outcome of persisting one poll result.
///
/// A monitor only owns a result while the settings revision it polled with is
/// still current. If a save or revocation landed while the network request was
/// in flight the result is stale and must be discarded rather than written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordPollOutcome {
    Recorded,
    Superseded,
}

fn decode<T: serde::de::DeserializeOwned>(json: &str) -> sqlx::Result<T> {
    serde_json::from_str(json).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

impl Db {
    pub async fn open(path: &str) -> anyhow::Result<Self> {
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let options = SqliteConnectOptions::from_str(path)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|error| sqlx::Error::Migrate(Box::new(error)))?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn health_check(&self) -> DbResult<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    /// Create a device and its default monitor configuration in one transaction.
    /// The plaintext token is returned once and never stored.
    pub async fn create_device(&self, label: &str) -> anyhow::Result<(Device, String)> {
        let id = token::new_id("dev");
        let token = token::new_token();
        let now = now_ms();
        let settings = serde_json::to_string(&RemoteSettings::default())?;

        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO devices (id, label, token_hash, created_at, settings_rev) VALUES (?, ?, ?, ?, 1)",
        )
        .bind(&id)
        .bind(label)
        .bind(token::hash_token(&token))
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO settings (device_id, revision, json, updated_at) VALUES (?, 1, ?, ?)")
            .bind(&id)
            .bind(&settings)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO alert_states (device_id, active, since, count, updated_at) VALUES (?, 0, NULL, 0, ?)",
        )
        .bind(&id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok((
            Device {
                id,
                label: label.to_string(),
                created_at: now,
                revoked_at: None,
                settings_rev: 1,
            },
            token,
        ))
    }

    pub async fn list_devices(&self) -> DbResult<Vec<DeviceSummary>> {
        let rows = sqlx::query(
            "SELECT d.id, d.label, d.created_at, d.revoked_at, d.settings_rev,
                    t.platform AS push_platform, t.invalid AS push_invalid,
                    s.ts AS snapshot_ts
             FROM devices d
             LEFT JOIN push_tokens t ON t.device_id = d.id
             LEFT JOIN snapshots s ON s.device_id = d.id
             ORDER BY d.created_at ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|row| DeviceSummary {
                id: row.get("id"),
                label: row.get("label"),
                created_at: row.get("created_at"),
                revoked_at: row.get("revoked_at"),
                settings_rev: row.get::<i64, _>("settings_rev") as u64,
                push_platform: row.get("push_platform"),
                push_invalid: row.get::<Option<i64>, _>("push_invalid").unwrap_or(0) != 0,
                snapshot_ts: row.get("snapshot_ts"),
            })
            .collect())
    }

    pub async fn device(&self, id: &str) -> DbResult<Option<Device>> {
        let row = sqlx::query(
            "SELECT id, label, created_at, revoked_at, settings_rev FROM devices WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| Device {
            id: row.get("id"),
            label: row.get("label"),
            created_at: row.get("created_at"),
            revoked_at: row.get("revoked_at"),
            settings_rev: row.get::<i64, _>("settings_rev") as u64,
        }))
    }

    pub async fn find_device_by_token_hash(&self, hash: &str) -> DbResult<Option<Device>> {
        let row = sqlx::query(
            "SELECT id, label, created_at, revoked_at, settings_rev
             FROM devices WHERE token_hash = ? AND revoked_at IS NULL",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| Device {
            id: row.get("id"),
            label: row.get("label"),
            created_at: row.get("created_at"),
            revoked_at: row.get("revoked_at"),
            settings_rev: row.get::<i64, _>("settings_rev") as u64,
        }))
    }

    pub async fn rotate_token(&self, device_id: &str) -> anyhow::Result<Option<String>> {
        let token = token::new_token();
        let result = sqlx::query("UPDATE devices SET token_hash = ? WHERE id = ? AND revoked_at IS NULL")
            .bind(token::hash_token(&token))
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Ok(None);
        }
        Ok(Some(token))
    }

    pub async fn revoke_device(&self, device_id: &str) -> DbResult<bool> {
        let now = now_ms();
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query("UPDATE devices SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL")
            .bind(now)
            .bind(device_id)
            .execute(&mut *tx)
            .await?;
        // Revocation must also stop anything still queued for this device.
        sqlx::query(
            "UPDATE push_events SET status = 'failed', last_error = 'device revoked'
             WHERE device_id = ? AND status IN ('pending', 'sending')",
        )
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn settings_revision(&self, device_id: &str) -> DbResult<Option<u64>> {
        let row = sqlx::query("SELECT settings_rev FROM devices WHERE id = ?")
            .bind(device_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|row| row.get::<i64, _>("settings_rev") as u64))
    }

    pub async fn load_settings(&self, device_id: &str) -> DbResult<Option<(u64, RemoteSettings)>> {
        let row = sqlx::query("SELECT revision, json FROM settings WHERE device_id = ?")
            .bind(device_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let json: String = row.get("json");
        Ok(Some((row.get::<i64, _>("revision") as u64, decode(&json)?)))
    }

    /// Optimistic-concurrency save. A stale revision is rejected instead of
    /// silently overwriting a newer configuration.
    pub async fn save_settings(
        &self,
        device_id: &str,
        expected_revision: u64,
        settings: &RemoteSettings,
    ) -> DbResult<SaveSettingsResult> {
        let now = now_ms();
        // `BEGIN IMMEDIATE` takes the write lock up front. Without it two
        // concurrent saves can both take a read snapshot and the loser fails
        // with SQLITE_BUSY_SNAPSHOT instead of observing the new revision.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        let device = sqlx::query("SELECT revoked_at, settings_rev FROM devices WHERE id = ?")
            .bind(device_id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(device) = device else {
            return Ok(SaveSettingsResult::Conflict(0));
        };
        if device.get::<Option<i64>, _>("revoked_at").is_some() {
            return Ok(SaveSettingsResult::Revoked);
        }
        let current = device.get::<i64, _>("settings_rev") as u64;
        if current != expected_revision {
            return Ok(SaveSettingsResult::Conflict(current));
        }

        let previous_json: Option<String> =
            sqlx::query_scalar("SELECT json FROM settings WHERE device_id = ?")
                .bind(device_id)
                .fetch_optional(&mut *tx)
                .await?;
        let previous_pair = previous_json
            .as_deref()
            .and_then(|json| serde_json::from_str::<RemoteSettings>(json).ok())
            .map(|settings| (settings.fiat_a, settings.fiat_b));

        let next_revision = current + 1;
        let json = serde_json::to_string(settings)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        sqlx::query(
            "UPDATE settings SET revision = ?, json = ?, updated_at = ? WHERE device_id = ?",
        )
        .bind(next_revision as i64)
        .bind(&json)
        .bind(now)
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE devices SET settings_rev = ? WHERE id = ?")
            .bind(next_revision as i64)
            .bind(device_id)
            .execute(&mut *tx)
            .await?;

        // Same rule as the desktop: a pair change makes the previous market
        // and crossing state meaningless. Other edits keep a live crossing.
        let pair_changed = previous_pair
            .as_ref()
            .is_some_and(|(a, b)| a != &settings.fiat_a || b != &settings.fiat_b);
        if pair_changed {
            sqlx::query("DELETE FROM snapshots WHERE device_id = ?")
                .bind(device_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE alert_states SET active = 0, since = NULL, updated_at = ? WHERE device_id = ?",
            )
            .bind(now)
            .bind(device_id)
            .execute(&mut *tx)
            .await?;
        }

        // A queued alert belongs to the configuration that produced it. Drop
        // anything still undelivered when the pair changes or notifications are
        // switched off, so an old-pair alert cannot arrive after the new save.
        if pair_changed || !settings.alert_notification {
            let reason = if pair_changed {
                "settings changed: trading pair replaced"
            } else {
                "settings changed: notifications disabled"
            };
            sqlx::query(
                "UPDATE push_events SET status = 'failed', last_error = ?
                 WHERE device_id = ? AND status IN ('pending', 'sending')",
            )
            .bind(reason)
            .bind(device_id)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(SaveSettingsResult::Updated(next_revision))
    }

    pub async fn load_snapshot(&self, device_id: &str) -> DbResult<Option<Snapshot>> {
        let row = sqlx::query("SELECT json FROM snapshots WHERE device_id = ?")
            .bind(device_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let json: String = row.get("json");
        Ok(Some(decode(&json)?))
    }

    pub async fn load_alert_state(&self, device_id: &str) -> DbResult<AlertState> {
        let row = sqlx::query(
            "SELECT active, since, count FROM alert_states WHERE device_id = ?",
        )
        .bind(device_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row
            .map(|row| AlertState {
                active: row.get::<i64, _>("active") != 0,
                since: row.get("since"),
                count: row.get::<i64, _>("count") as u32,
                // Not persisted: after a restart the next "improved" step is
                // measured from the next fresh alert.
                notified_net: None,
            })
            .unwrap_or_default())
    }

    /// Persist one poll: snapshot, crossing state and (optionally) the pending
    /// push event, all in one transaction before any delivery attempt.
    ///
    /// The settings revision and device revocation are re-checked *inside* the
    /// same immediate transaction that writes them. A result produced against a
    /// superseded configuration is discarded as a whole, so it can never
    /// resurrect a snapshot or alert cleared by a concurrent settings save.
    pub async fn record_poll(
        &self,
        device_id: &str,
        revision: u64,
        snapshot: &Snapshot,
        alert: &AlertState,
        push: Option<&PushDraft>,
    ) -> DbResult<RecordPollOutcome> {
        let now = now_ms();
        let json =
            serde_json::to_string(snapshot).map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        let device = sqlx::query("SELECT revoked_at, settings_rev FROM devices WHERE id = ?")
            .bind(device_id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(device) = device else {
            tx.rollback().await?;
            return Ok(RecordPollOutcome::Superseded);
        };
        let revoked = device.get::<Option<i64>, _>("revoked_at").is_some();
        let current = device.get::<i64, _>("settings_rev") as u64;
        if revoked || current != revision {
            tx.rollback().await?;
            return Ok(RecordPollOutcome::Superseded);
        }

        sqlx::query(
            "INSERT INTO snapshots (device_id, json, ts, updated_at) VALUES (?, ?, ?, ?)
             ON CONFLICT(device_id) DO UPDATE SET json = excluded.json, ts = excluded.ts, updated_at = excluded.updated_at",
        )
        .bind(device_id)
        .bind(&json)
        .bind(snapshot.ts)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO alert_states (device_id, active, since, count, updated_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(device_id) DO UPDATE SET active = excluded.active, since = excluded.since, count = excluded.count, updated_at = excluded.updated_at",
        )
        .bind(device_id)
        .bind(if alert.active { 1i64 } else { 0i64 })
        .bind(alert.since)
        .bind(alert.count as i64)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        if let Some(push) = push {
            sqlx::query(
                "INSERT INTO push_events (id, device_id, kind, title, body, observation_ts, created_at, expires_at, status, attempts, next_attempt_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'pending', 0, ?)",
            )
            .bind(&push.id)
            .bind(device_id)
            .bind(&push.kind)
            .bind(&push.title)
            .bind(&push.body)
            .bind(push.observation_ts)
            .bind(now)
            .bind(push.expires_at)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(RecordPollOutcome::Recorded)
    }

    pub async fn enqueue_push(
        &self,
        device_id: &str,
        draft: &PushDraft,
    ) -> DbResult<()> {
        let now = now_ms();
        sqlx::query(
            "INSERT INTO push_events (id, device_id, kind, title, body, observation_ts, created_at, expires_at, status, attempts, next_attempt_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'pending', 0, ?)",
        )
        .bind(&draft.id)
        .bind(device_id)
        .bind(&draft.kind)
        .bind(&draft.title)
        .bind(&draft.body)
        .bind(draft.observation_ts)
        .bind(now)
        .bind(draft.expires_at)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn load_push_token(&self, device_id: &str) -> DbResult<Option<PushToken>> {
        let row = sqlx::query(
            "SELECT device_id, token, platform, apns_environment, invalid FROM push_tokens WHERE device_id = ?",
        )
        .bind(device_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| PushToken {
            device_id: row.get("device_id"),
            token: row.get("token"),
            platform: row.get("platform"),
            apns_environment: row.get("apns_environment"),
            invalid: row.get::<i64, _>("invalid") != 0,
        }))
    }

    pub async fn save_push_token(
        &self,
        device_id: &str,
        push_token: &str,
        platform: &str,
        apns_environment: Option<&str>,
    ) -> DbResult<()> {
        let now = now_ms();
        sqlx::query(
            "INSERT INTO push_tokens (device_id, token, platform, apns_environment, updated_at, invalid)
             VALUES (?, ?, ?, ?, ?, 0)
             ON CONFLICT(device_id) DO UPDATE SET
                token = excluded.token,
                platform = excluded.platform,
                apns_environment = excluded.apns_environment,
                updated_at = excluded.updated_at,
                invalid = 0",
        )
        .bind(device_id)
        .bind(push_token)
        .bind(platform)
        .bind(apns_environment)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn mark_push_token_invalid(&self, device_id: &str) -> DbResult<()> {
        sqlx::query("UPDATE push_tokens SET invalid = 1, updated_at = ? WHERE device_id = ?")
            .bind(now_ms())
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Pending events that are due for a delivery attempt, including events
    /// whose token is missing or whose device has been revoked (the dispatcher
    /// closes those out without sending).
    pub async fn due_push_events(&self, now: i64, limit: i64) -> DbResult<Vec<PendingPush>> {
        let rows = sqlx::query(
            "SELECT e.id, e.device_id, e.kind, e.title, e.body, e.observation_ts, e.expires_at, e.attempts,
                    t.token, t.platform, t.apns_environment, t.invalid,
                    d.revoked_at
             FROM push_events e
             JOIN devices d ON d.id = e.device_id
             LEFT JOIN push_tokens t ON t.device_id = e.device_id
             WHERE e.status = 'pending' AND e.next_attempt_at <= ?
             ORDER BY e.next_attempt_at ASC
             LIMIT ?",
        )
        .bind(now)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|row| {
                let push_token: Option<String> = row.get("token");
                let token = push_token.map(|token| PushToken {
                    device_id: row.get("device_id"),
                    token,
                    platform: row.get::<Option<String>, _>("platform").unwrap_or_default(),
                    apns_environment: row.get("apns_environment"),
                    invalid: row.get::<Option<i64>, _>("invalid").unwrap_or(0) != 0,
                });
                PendingPush {
                    id: row.get("id"),
                    device_id: row.get("device_id"),
                    kind: row.get("kind"),
                    title: row.get("title"),
                    body: row.get("body"),
                    observation_ts: row.get("observation_ts"),
                    expires_at: row.get("expires_at"),
                    attempts: row.get::<i64, _>("attempts") as u32,
                    token,
                    device_revoked: row.get::<Option<i64>, _>("revoked_at").is_some(),
                }
            })
            .collect())
    }

    pub async fn mark_push_sent(&self, event_id: &str) -> DbResult<()> {
        // Terminal transition: never rewrite an event that was revoked, failed
        // or expired between selection and delivery.
        sqlx::query(
            "UPDATE push_events SET status = 'sent' WHERE id = ? AND status IN ('pending', 'sending')",
        )
        .bind(event_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn reschedule_push(
        &self,
        event_id: &str,
        attempts: u32,
        next_attempt_at: i64,
        error: &str,
    ) -> DbResult<()> {
        sqlx::query(
            "UPDATE push_events SET attempts = ?, next_attempt_at = ?, last_error = ? WHERE id = ? AND status = 'pending'",
        )
        .bind(attempts as i64)
        .bind(next_attempt_at)
        .bind(error)
        .bind(event_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn fail_push(&self, event_id: &str, error: &str) -> DbResult<()> {
        sqlx::query(
            "UPDATE push_events SET status = 'failed', last_error = ?
             WHERE id = ? AND status IN ('pending', 'sending')",
        )
        .bind(error)
        .bind(event_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn expire_push(&self, event_id: &str) -> DbResult<()> {
        sqlx::query(
            "UPDATE push_events SET status = 'expired', last_error = 'expired'
             WHERE id = ? AND status IN ('pending', 'sending')",
        )
        .bind(event_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn count_devices(&self, active_only: bool) -> DbResult<i64> {
        let sql = if active_only {
            "SELECT COUNT(*) FROM devices WHERE revoked_at IS NULL"
        } else {
            "SELECT COUNT(*) FROM devices"
        };
        sqlx::query_scalar(sql).fetch_one(&self.pool).await
    }

    pub async fn push_event_status(&self, id: &str) -> DbResult<Option<(String, u32, Option<String>)>> {
        let row = sqlx::query("SELECT status, attempts, last_error FROM push_events WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|row| {
            (
                row.get("status"),
                row.get::<i64, _>("attempts") as u32,
                row.get("last_error"),
            )
        }))
    }
}

/// Used by the monitor to decode persisted settings onto desktop defaults.
pub fn settings_from_remote(remote: RemoteSettings) -> Settings {
    remote.apply_to(&Settings::default())
}
