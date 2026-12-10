//! CrossRate — Binance P2P cross-rate monitor.
//!
//! The macOS build is a menu-bar popover with a local engine. Mobile builds use
//! the same React UI and Rust core but obtain snapshots from the monitoring
//! service; they have no tray, autostart, vibrancy or hidden-window behaviour.

mod alerts;
#[cfg(desktop)]
mod appearance;
mod commands;
#[cfg(desktop)]
mod engine;
#[cfg(mobile)]
mod remote;
mod settings;
mod state;
mod trades;
#[cfg(desktop)]
mod tray;
mod util;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_notification::init());

    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_crossrate_mobile::init());

    #[cfg(target_os = "macos")]
    let builder = builder.plugin(tauri_plugin_autostart::init(
        tauri_plugin_autostart::MacosLauncher::LaunchAgent,
        None,
    ));

    builder
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::get_snapshot,
            commands::save_settings,
            commands::refresh_now,
            commands::discover_pay_methods,
            commands::list_fiats,
            commands::open_advertiser,
            commands::play_sound_cmd,
            commands::test_alert,
            commands::hide_window,
            commands::quit_app,
            commands::set_window_height,
            commands::set_appearance,
            commands::get_accent,
            commands::app_version,
            commands::get_platform,
            #[cfg(mobile)]
            remote::get_connection_status,
            #[cfg(mobile)]
            remote::connect_server,
            #[cfg(mobile)]
            remote::disconnect_server,
            #[cfg(mobile)]
            remote::get_monitor_health,
            #[cfg(mobile)]
            remote::take_notification_open,
            #[cfg(mobile)]
            remote::get_push_status,
            #[cfg(mobile)]
            remote::register_push,
            #[cfg(mobile)]
            remote::enroll_ntfy,
            commands::record_trade,
            commands::trade_stats,
        ])
        .setup(|app| {
            #[cfg(desktop)]
            setup_desktop(app)?;
            #[cfg(mobile)]
            setup_mobile(app)?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build CrossRate")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            {
                match event {
                    // macOS calls applicationShouldHandleReopen when the app is
                    // activated with no visible windows — that is what happens
                    // when the user clicks a CrossRate notification.
                    tauri::RunEvent::Reopen { .. } => {
                        crate::util::log_line("reopen -> showing popup");
                        tray::show_popup(app);
                    }
                    tauri::RunEvent::ExitRequested { api, code, .. } => {
                        // Closing the popup must not quit a menu bar app.
                        if code.is_none() {
                            api.prevent_exit();
                        }
                    }
                    _ => {}
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (app, event);
            }
        });
}

#[cfg(desktop)]
fn setup_desktop(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    // Join every Space (incl. full-screen apps) from the first launch.
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window("main") {
        tray::float_over_full_screen(&window);
    }

    // Native popover material behind the transparent webview, so the panel
    // picks up the desktop and both appearances for free.
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window("main") {
        use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial, NSVisualEffectState};
        let _ = apply_vibrancy(
            &window,
            NSVisualEffectMaterial::Popover,
            Some(NSVisualEffectState::Active),
            Some(12.0),
        );
    }

    let handle = app.handle().clone();
    let first_run = !settings::path(&handle).exists();
    let settings = settings::load(&handle);
    let wants_autostart = settings.launch_at_login;

    // Match the native material to the saved theme from the first frame.
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_theme(match settings.theme.as_str() {
            "light" => Some(tauri::Theme::Light),
            "dark" => Some(tauri::Theme::Dark),
            _ => None,
        });
    }

    app.manage(state::AppState::new(settings.clone()));
    tray::build(&handle)?;
    commands::apply_autostart(&handle, wants_autostart);

    if first_run {
        // Anchored under the status item (falls back to the top-right corner),
        // never the middle of the display.
        tray::show_popup(&handle);
    }

    if let Some(window) = app.get_webview_window("main") {
        let window_handle = window.clone();
        window.on_window_event(move |event| match event {
            tauri::WindowEvent::Focused(false) => {
                // Hidden automatically like a native popover.
                if std::env::var("CROSSRATE_NO_AUTOHIDE").is_err() {
                    if let Some(state) = window_handle.try_state::<state::AppState>() {
                        let now = crate::util::now_ms();
                        let shown_at = state
                            .last_shown_ms
                            .load(std::sync::atomic::Ordering::Relaxed);
                        // The blur that happens while the panel is still taking
                        // focus is not the user clicking away.
                        if shown_at > 0 && now - shown_at < 400 {
                            return;
                        }
                        state
                            .last_hidden_ms
                            .store(now, std::sync::atomic::Ordering::Relaxed);
                    }
                    let _ = window_handle.hide();
                }
            }
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window_handle.hide();
            }
            _ => {}
        });
    }

    let engine_handle = handle.clone();
    tauri::async_runtime::spawn(engine::run(engine_handle));
    Ok(())
}

/// Mobile setup: local theme/preferences and IPC commands exist, but there is
/// no tray or local polling. Milestone 4 adds the remote monitor client here.
#[cfg(mobile)]
fn setup_mobile(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let settings = settings::load(&handle);
    app.manage(state::AppState::new(settings));
    // Credentials live in Keychain/Keystore; load them before the UI asks for
    // its first settings snapshot. No network call happens here.
    tauri::async_runtime::block_on(remote::restore(&handle));

    // Debug-only simulator/CI hook: seed real credentials without automating
    // the keyboard. Never compiled into release builds.
    #[cfg(debug_assertions)]
    if let (Ok(url), Ok(token)) = (
        std::env::var("CROSSRATE_E2E_URL"),
        std::env::var("CROSSRATE_E2E_TOKEN"),
    ) {
        if !url.trim().is_empty() && !token.trim().is_empty() {
            let managed = handle.state::<state::AppState>();
            if let Err(error) = tauri::async_runtime::block_on(
                managed.remote.debug_connect(&handle, &url, &token),
            ) {
                eprintln!("[crossrate] E2E credential seed failed: {error}");
            }
        }
    }
    Ok(())
}
