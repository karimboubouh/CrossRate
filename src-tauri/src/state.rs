//! Process-wide state shared by the polling engine and the IPC commands.

use crate::fx::FxState;
use crate::model::{Settings, Snapshot};
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::time::Duration;
use tokio::sync::{Mutex, Notify, RwLock};

pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";

pub use crate::signal::AlertRuntime;

pub struct AppState {
    pub settings: RwLock<Settings>,
    pub settings_rev: AtomicU64,
    pub snapshot: RwLock<Option<Snapshot>>,
    pub http: reqwest::Client,
    /// Wakes the polling loop immediately (manual refresh / settings change).
    pub wake: Notify,
    pub fx: RwLock<FxState>,
    pub alert: Mutex<AlertRuntime>,
    /// Rolling rate history for the current pair (loaded lazily by the engine).
    pub history: Mutex<crate::history::History>,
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
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::ORIGIN,
            reqwest::header::HeaderValue::from_static("https://p2p.binance.com"),
        );
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("application/json"),
        );

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .user_agent(USER_AGENT)
            .default_headers(headers)
            .build()
            .expect("could not build the HTTP client");

        Self {
            settings: RwLock::new(settings),
            settings_rev: AtomicU64::new(1),
            snapshot: RwLock::new(None),
            http,
            wake: Notify::new(),
            fx: RwLock::new(FxState::default()),
            alert: Mutex::new(AlertRuntime::default()),
            history: Mutex::new(crate::history::History::default()),
            save_lock: Mutex::new(()),
            last_hidden_ms: std::sync::atomic::AtomicI64::new(0),
            last_shown_ms: std::sync::atomic::AtomicI64::new(0),
            tray_alerting: std::sync::atomic::AtomicBool::new(false),
            pay_cache: Mutex::new(HashMap::new()),
        }
    }
}
