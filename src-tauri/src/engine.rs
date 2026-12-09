//! Host adapter for the shared engine: owns the macOS event loop, revision
//! checks, notifications, tray updates and UI events.

use crate::alerts;
use crate::state::AppState;
#[cfg(desktop)]
use crate::tray;
use crate::util::{log_line, now_ms};
use crossrate_core::alert::alert_text_for;
use crossrate_core::engine::{fetch_market, finish_poll_with_history, summarize};
use crossrate_core::history;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

pub const SNAPSHOT_EVENT: &str = "crossrate://snapshot";

pub async fn run(app: AppHandle) {
    // Give the webview a moment to attach its event listeners.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut consecutive_failures: u32 = 0;
    // One-off diagnostics: where the status item actually sits.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    #[cfg(desktop)]
    {
        if let Some(rect) = tray::rect(&app) {
            log_line(&format!(
                "status item rect: pos={:?} size={:?}",
                rect.position, rect.size
            ));
        } else {
            log_line("status item rect unavailable");
        }
    }
    let data_dir = crate::settings::dir(&app);

    let data_dir = crate::settings::dir(&app);

    loop {
        let started = Instant::now();
        let state = app.state::<AppState>();
        let settings = state.settings.read().await.clone();
        let rev = state
            .settings_rev
            .load(std::sync::atomic::Ordering::Relaxed);

        // Register interest *before* the slow network work. `Notify` stores no
        // permit, so a wake-up raised during the poll would otherwise be lost.
        let wake = state.wake.notified();
        tokio::pin!(wake);

        // FX: copy the cache out, fetch without holding the lock, write back.
        let fx_before = state.fx.read().await.clone();
        let data = fetch_market(&state.http, &settings, &fx_before).await;
        let failed = data.failed();
        *state.fx.write().await = data.fx.clone();

        // If the user saved settings while this poll was in flight, the numbers
        // belong to the previous configuration: drop them and poll again.
        if state
            .settings_rev
            .load(std::sync::atomic::Ordering::Relaxed)
            != rev
        {
            log_line("settings changed during poll; discarding result");
            continue;
        }

        let now = now_ms();
        let base_ms = settings.refresh_secs * 1000;
        let backoff_ms = if consecutive_failures > 0 {
            (1u64 << consecutive_failures.min(4)) * 1000
        } else {
            0
        };
        let interval_ms = base_ms.max(backoff_ms);
        let next_poll_ms = now + interval_ms as i64;

        let previous = state.snapshot.read().await.clone();
        let (snapshot, fresh_alert, improved) = {
            let mut hist = state.history.lock().await;
            // Rate history is per pair and lives next to the settings file.
            if !hist.is_for(&settings.fiat_a, &settings.fiat_b) {
                if hist.dirty {
                    let _ = history::save(&data_dir, &mut hist, now);
                }
                *hist = history::load(&data_dir, &settings.fiat_a, &settings.fiat_b);
            }
            let mut alert = state.alert.lock().await;
            let result = finish_poll_with_history(
                &settings,
                rev,
                data,
                now,
                next_poll_ms,
                previous.as_ref(),
                &mut alert,
                Some(&mut hist),
            );
            if hist.should_save(now) {
                if let Err(error) = history::save(&data_dir, &mut hist, now) {
                    log_line(&format!("history save failed: {error}"));
                }
            }
            (result.snapshot, result.fresh_alert, result.improved)
        };

        if failed {
            consecutive_failures = consecutive_failures.saturating_add(1);
        } else {
            consecutive_failures = 0;
        }

        if fresh_alert {
            let (title, body) = alert_text_for(&snapshot, &settings, improved);
            log_line(&format!("ALERT \"{title}\" | \"{body}\""));
            if settings.alert_notification {
                alerts::notify(&app, &title, &body);
            }
            if settings.alert_sound {
                alerts::play_sound(&settings.sound_name);
            }
        }

        *state.snapshot.write().await = Some(snapshot.clone());
        let _ = app.emit(SNAPSHOT_EVENT, &snapshot);
        #[cfg(desktop)]
        tray::update(&app, &snapshot);

        log_line(&summarize(&snapshot));

        let elapsed_ms = started.elapsed().as_millis() as u64;
        let sleep_ms = interval_ms.saturating_sub(elapsed_ms).max(1_200);

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
            _ = &mut wake => {
                log_line("woken early by settings change or manual refresh");
            }
        }
    }
}
