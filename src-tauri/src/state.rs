//! Process-wide state shared by the polling engine and the IPC commands.

use crossrate_core::engine::AlertState;
use crossrate_core::fx::FxState;
use crossrate_core::model::{Settings, Snapshot};
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use tokio::sync::{Mutex, Notify, RwLock};

pub struct AppState {
    pub settings: RwLock<Settings>,
    pub settings_rev: AtomicU64,
    pub snapshot: RwLock<Option<Snapshot>>,
    pub http: reqwest::Client,
    /// Wakes the polling loop immediately (manual refresh / settings change).
    pub wake: Notify,
    pub fx: RwLock<FxState>,
    pub alert: Mutex<AlertState>,
    /// Serialises settings writes so concurrent saves cannot interleave.
    pub save_lock: Mutex<()>,
    /// When the popup last hid itself because it lost focus (ms since epoch).
    /// A tray click right after that is a toggle-off, not a reopen.
    pub last_hidden_ms: std::sync::atomic::AtomicI64,
    /// When the panel was last shown (ms). Blur events right after a show are
    /// ignored: an accessory app cannot always take focus instantly, and hiding
    /// on that first blur made the popup flash and vanish.
    pub last_shown_ms: std::sync::atomic::AtomicI64,
    /// Last alert-visual state pushed to the tray (avoids repainting).
    pub tray_alerting: std::sync::atomic::AtomicBool,
    /// Cached payment-method discovery: key -> (fetched_at_ms, methods).
    pub pay_cache: Mutex<HashMap<String, (i64, Vec<String>)>>,
}

impl AppState {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings: RwLock::new(settings),
            settings_rev: AtomicU64::new(1),
            snapshot: RwLock::new(None),
            http: crossrate_core::http::client(),
            wake: Notify::new(),
            fx: RwLock::new(FxState::default()),
            alert: Mutex::new(AlertState::default()),
            save_lock: Mutex::new(()),
            last_hidden_ms: std::sync::atomic::AtomicI64::new(0),
            last_shown_ms: std::sync::atomic::AtomicI64::new(0),
            tray_alerting: std::sync::atomic::AtomicBool::new(false),
            pay_cache: Mutex::new(HashMap::new()),
        }
    }
}
