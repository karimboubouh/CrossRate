//! Host-only helpers. Formatting lives in `crossrate-core`; this module adds
//! diagnostics that belong to the desktop process.

#[cfg(desktop)]
pub use crossrate_core::util::*;

/// Diagnostic line on stderr, enabled with `CROSSRATE_LOG=1`. Finder-launched
/// apps have no terminal, so this stays opt-in and never writes to disk.
#[cfg(desktop)]
pub fn log_line(message: &str) {
    if std::env::var("CROSSRATE_LOG").is_ok() {
        eprintln!("[crossrate] {message}");
    }
    // Optional file sink: Finder/LaunchServices launches have no terminal, so
    // troubleshooting uses `launchctl setenv CROSSRATE_LOG_FILE /tmp/x.log`.
    if let Ok(path) = std::env::var("CROSSRATE_LOG_FILE") {
        if !path.trim().is_empty() {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(file, "[crossrate] {message}");
            }
        }
    }
}
