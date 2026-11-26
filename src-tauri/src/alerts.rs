//! Native notifications and alert sounds.
//!
//! Desktop sound playback is macOS-only. Mobile remote push is implemented by
//! the dedicated plugin in Milestone 5; this module only covers the local
//! notification path.

#[cfg(desktop)]
use tauri::AppHandle;

#[cfg(target_os = "macos")]
use crossrate_core::model::SOUNDS;

#[cfg(target_os = "macos")]
pub fn play_sound(name: &str) {
    let clean = if SOUNDS.contains(&name) {
        name
    } else {
        "Glass"
    };
    let path = format!("/System/Library/Sounds/{clean}.aiff");
    let _ = std::process::Command::new("afplay").arg(path).spawn();
}

#[cfg(not(target_os = "macos"))]
pub fn play_sound(_name: &str) {}

/// Send a native notification. On macOS it falls back to AppleScript when the
/// app is not allowed to use the notification centre (e.g. unsigned dev builds).
#[cfg(desktop)]
pub fn notify(app: &AppHandle, title: &str, body: &str) -> bool {
    use tauri_plugin_notification::NotificationExt;
    match app
        .notification()
        .builder()
        .title(title)
        .body(body)
        .show()
    {
        Ok(()) => true,
        Err(_) => {
            #[cfg(target_os = "macos")]
            osascript_notify(title, body);
            #[cfg(not(target_os = "macos"))]
            let _ = (title, body);
            false
        }
    }
}

#[cfg(target_os = "macos")]
pub fn osascript_notify(title: &str, body: &str) {
    let script = format!(
        "display notification \"{}\" with title \"{}\"",
        escape(body),
        escape(title)
    );
    let _ = std::process::Command::new("osascript")
        .args(["-e", &script])
        .spawn();
}

#[cfg(target_os = "macos")]
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}
