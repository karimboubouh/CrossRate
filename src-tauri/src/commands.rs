//! IPC commands exposed to the React frontend.

use crate::state::AppState;
#[cfg(desktop)]
use crate::settings as settings_store;
use crossrate_core::model::*;
#[cfg(desktop)]
use crossrate_core::util::now_ms;
#[cfg(desktop)]
use tauri::Emitter;
use tauri::{AppHandle, State};

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<Settings, String> {
    #[cfg(mobile)]
    {
        state.remote.get_settings().await
    }
    #[cfg(not(mobile))]
    {
        Ok(state.settings.read().await.clone())
    }
}

#[tauri::command]
pub async fn get_snapshot(state: State<'_, AppState>) -> Result<Option<Snapshot>, String> {
    #[cfg(mobile)]
    {
        state.remote.get_snapshot().await
    }
    #[cfg(not(mobile))]
    {
        Ok(state.snapshot.read().await.clone())
    }
}

#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    #[cfg(mobile)]
    {
        state.remote.save_settings(&app, settings).await
    }
    #[cfg(not(mobile))]
    {
        save_settings_local(app, state, settings).await
    }
}

#[cfg(desktop)]
async fn save_settings_local(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    // Serialise writes: concurrent saves (e.g. tapping a favourite while the
    // settings sheet is open) must not interleave memory and disk.
    let _guard = state.save_lock.lock().await;

    let previous = state.settings.read().await.clone();
    let validated = settings.validate()?;
    settings_store::save(&app, &validated)?;

    let pair_changed =
        previous.fiat_a != validated.fiat_a || previous.fiat_b != validated.fiat_b;
    let mid_changed = pair_changed || previous.mid_override != validated.mid_override;

    *state.settings.write().await = validated.clone();
    state
        .settings_rev
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    // Only a pair change makes the current market meaningless. Other edits
    // (favourites, theme, threshold) must NOT re-arm the alert, otherwise the
    // same still-open crossing would notify a second time.
    if pair_changed {
        crossrate_core::signal::clear(&mut *state.alert.lock().await);
        *state.snapshot.write().await = None;
    }

    if mid_changed {
        *state.fx.write().await = crossrate_core::fx::FxState::default();
    }

    if previous.launch_at_login != validated.launch_at_login {
        apply_autostart(&app, validated.launch_at_login);
    }

    let _ = app.emit("crossrate://settings", &validated);
    // notify_one stores a permit, so the wake cannot be lost if the engine is
    // in the middle of a poll.
    state.wake.notify_one();
    Ok(validated)
}

/// Log a completed trade with CrossRate's current quote, so realised and
/// quoted rates can be compared over time.
#[tauri::command]
pub async fn record_trade(
    app: AppHandle,
    state: State<'_, AppState>,
    amount_a: f64,
    amount_b: f64,
) -> Result<crate::trades::TradeStats, String> {
    crate::trades::validate(amount_a, amount_b)?;
    let settings = state.settings.read().await.clone();
    let snapshot = state.snapshot.read().await.clone();
    let live = snapshot.filter(|s| {
        s.fiat_a == settings.fiat_a && s.fiat_b == settings.fiat_b && s.j.is_some()
    });
    let trade = crate::trades::Trade {
        ts: now_ms(),
        fiat_a: settings.fiat_a.clone(),
        fiat_b: settings.fiat_b.clone(),
        amount_a,
        amount_b,
        quoted_net: live
            .as_ref()
            .and_then(|s| s.j.map(|j| net_rate(&settings, j, amount_a))),
        quoted_gross: live.as_ref().and_then(|s| s.j),
        mid: live.as_ref().and_then(|s| s.mid),
    };
    let dir = settings_store::dir(&app);
    crate::trades::append(&dir, &trade)?;
    let all = crate::trades::load(&dir);
    Ok(crate::trades::stats(&all, &settings.fiat_a, &settings.fiat_b))
}

#[tauri::command]
pub async fn trade_stats(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<crate::trades::TradeStats, String> {
    let settings = state.settings.read().await.clone();
    let all = crate::trades::load(&settings_store::dir(&app));
    Ok(crate::trades::stats(&all, &settings.fiat_a, &settings.fiat_b))
}

#[tauri::command]
pub async fn refresh_now(state: State<'_, AppState>) -> Result<(), String> {
    #[cfg(mobile)]
    {
        state.remote.refresh_now().await
    }
    #[cfg(not(mobile))]
    {
        state.wake.notify_one();
        Ok(())
    }
}

#[tauri::command]
pub async fn discover_pay_methods(
    state: State<'_, AppState>,
    fiat: String,
    side: String,
) -> Result<Vec<String>, String> {
    #[cfg(mobile)]
    {
        state.remote.discover_pay_methods(&fiat, &side).await
    }
    #[cfg(not(mobile))]
    {
        let code = normalize_fiat(&fiat).ok_or_else(|| "Invalid currency code".to_string())?;
        let leg = LegSide::parse(&side).ok_or_else(|| "Invalid side".to_string())?;
        let key = format!("{code}-{}", leg.trade_type());
        let now = now_ms();

        {
            let cache = state.pay_cache.lock().await;
            if let Some((cached_at, methods)) = cache.get(&key) {
                if now - cached_at < 10 * 60 * 1000 {
                    return Ok(methods.clone());
                }
            }
        }

        let methods =
            crossrate_core::binance::discover_pay_methods(&state.http, &code, leg).await?;
        state
            .pay_cache
            .lock()
            .await
            .insert(key, (now, methods.clone()));
        Ok(methods)
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    accent_light: String,
    accent_dark: String,
    dark: bool,
}

#[tauri::command]
pub fn get_accent() -> Appearance {
    #[cfg(target_os = "macos")]
    {
        let (accent_light, accent_dark) = crate::appearance::accent_colors();
        return Appearance {
            accent_light,
            accent_dark,
            dark: crate::appearance::is_dark(),
        };
    }
    #[cfg(not(target_os = "macos"))]
    Appearance {
        accent_light: "#007aff".to_string(),
        accent_dark: "#0a84ff".to_string(),
        dark: false,
    }
}

#[tauri::command]
pub fn get_platform() -> &'static str {
    #[cfg(target_os = "ios")]
    {
        "ios"
    }
    #[cfg(target_os = "android")]
    {
        "android"
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        "macos"
    }
}

#[tauri::command]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub fn list_fiats() -> Vec<FiatInfo> {
    fiat_list()
}

#[tauri::command]
pub fn open_advertiser(user_no: String) -> Result<(), String> {
    if user_no.is_empty() || !user_no.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("Invalid advertiser id".to_string());
    }
    let url = format!("https://p2p.binance.com/en/advertiserDetail?advertiser_no={user_no}");
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&url)
            .spawn()
            .map_err(|e| format!("Could not open the browser: {e}"))?;
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = url;
        Err("Advertiser profiles open in the desktop app".to_string())
    }
}

#[tauri::command]
pub fn play_sound_cmd(name: String) {
    crate::alerts::play_sound(&name);
}

/// Sends a notification with the exact production copy, so the user can judge
/// the wording without waiting for a real opportunity.
#[tauri::command]
pub async fn test_alert(
    app: AppHandle,
    state: State<'_, AppState>,
    sound: String,
) -> Result<(), String> {
    #[cfg(mobile)]
    {
        let _ = (app, sound);
        state.remote.test_alert().await
    }
    #[cfg(desktop)]
    {
        test_alert_local(app, state, sound).await
    }
}

#[cfg(desktop)]
async fn test_alert_local(
    app: AppHandle,
    state: State<'_, AppState>,
    sound: String,
) -> Result<(), String> {
    crate::alerts::play_sound(&sound);
    let settings = state.settings.read().await.clone();
    let snapshot = state.snapshot.read().await.clone();
    let (title, body) = match snapshot {
        Some(snapshot) if snapshot.j.is_some() => crossrate_core::alert::alert_text(&snapshot, &settings),
        _ => (
            format!("{} → {} · waiting for data", settings.fiat_a, settings.fiat_b),
            "No live market data yet — the alert will look like this once quotes load.".to_string(),
        ),
    };
    crate::alerts::notify(&app, &title, &body);
    Ok(())
}

/// Native popovers hug their content; the webview reports the measured height.
/// Pin the native window appearance. This is what makes the NSVisualEffectView
/// material and the webview's own `prefers-color-scheme` agree with the chosen
/// theme — otherwise a pinned theme fights the macOS appearance and the panel
/// becomes unreadable.
#[tauri::command]
pub fn set_appearance(window: tauri::WebviewWindow, theme: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let value = match theme.as_str() {
            "light" => Some(tauri::Theme::Light),
            "dark" => Some(tauri::Theme::Dark),
            _ => None,
        };
        window.set_theme(value).map_err(|error| error.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, theme);
        Ok(())
    }
}

#[tauri::command]
pub fn set_window_height(window: tauri::WebviewWindow, height: f64) {
    #[cfg(desktop)]
    {
        if !height.is_finite() {
            return;
        }
        let target = height.clamp(320.0, 780.0);
        let _ = window.set_size(tauri::LogicalSize::new(408.0, target));
    }
    #[cfg(not(desktop))]
    {
        let _ = (window, height);
    }
}

#[tauri::command]
pub fn hide_window(window: tauri::WebviewWindow) {
    #[cfg(desktop)]
    {
        let _ = window.hide();
    }
    #[cfg(not(desktop))]
    {
        let _ = window;
    }
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    #[cfg(desktop)]
    app.exit(0);
    #[cfg(not(desktop))]
    let _ = app;
}

#[cfg(target_os = "macos")]
pub fn apply_autostart(app: &AppHandle, enabled: bool) {
    use tauri_plugin_autostart::ManagerExt;
    let autolaunch = app.autolaunch();
    let result = if enabled {
        autolaunch.enable()
    } else {
        autolaunch.disable()
    };
    if let Err(error) = result {
        crate::util::log_line(&format!("autostart update failed: {error}"));
    }
}

#[cfg(all(desktop, not(target_os = "macos")))]
pub fn apply_autostart(_app: &AppHandle, _enabled: bool) {}
