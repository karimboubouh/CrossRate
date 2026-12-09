//! Core domain types shared between the polling engine, the tray and the frontend.

use serde::{Deserialize, Serialize};

/// Binance P2P asset we always bridge through.
pub const ASSET: &str = "USDT";
/// Offers requested per page from the Binance P2P search endpoint.
pub const PAGE_ROWS: u32 = 20;

/// Alert sounds that ship with macOS (`/System/Library/Sounds/<name>.aiff`).
pub const SOUNDS: &[&str] = &[
    "Glass",
    "Ping",
    "Submarine",
    "Funk",
    "Hero",
    "Pop",
    "Purr",
    "Tink",
];

/// Currencies we offer in the picker. Any ISO code can still be typed manually.
pub const FIATS: &[(&str, &str)] = &[
    ("AED", "UAE Dirham"),
    ("ARS", "Argentine Peso"),
    ("AUD", "Australian Dollar"),
    ("AZN", "Azerbaijani Manat"),
    ("BDT", "Bangladeshi Taka"),
    ("BHD", "Bahraini Dinar"),
    ("BRL", "Brazilian Real"),
    ("CAD", "Canadian Dollar"),
    ("CHF", "Swiss Franc"),
    ("CLP", "Chilean Peso"),
    ("CNY", "Chinese Yuan"),
    ("COP", "Colombian Peso"),
    ("CZK", "Czech Koruna"),
    ("DKK", "Danish Krone"),
    ("DZD", "Algerian Dinar"),
    ("EGP", "Egyptian Pound"),
    ("EUR", "Euro"),
    ("GBP", "British Pound"),
    ("GEL", "Georgian Lari"),
    ("GHS", "Ghanaian Cedi"),
    ("HKD", "Hong Kong Dollar"),
    ("HUF", "Hungarian Forint"),
    ("IDR", "Indonesian Rupiah"),
    ("INR", "Indian Rupee"),
    ("JOD", "Jordanian Dinar"),
    ("JPY", "Japanese Yen"),
    ("KES", "Kenyan Shilling"),
    ("KGS", "Kyrgyzstani Som"),
    ("KRW", "South Korean Won"),
    ("KWD", "Kuwaiti Dinar"),
    ("KZT", "Kazakhstani Tenge"),
    ("LKR", "Sri Lankan Rupee"),
    ("MAD", "Moroccan Dirham"),
    ("MXN", "Mexican Peso"),
    ("MYR", "Malaysian Ringgit"),
    ("NGN", "Nigerian Naira"),
    ("NOK", "Norwegian Krone"),
    ("NPR", "Nepalese Rupee"),
    ("NZD", "New Zealand Dollar"),
    ("OMR", "Omani Rial"),
    ("PEN", "Peruvian Sol"),
    ("PHP", "Philippine Peso"),
    ("PKR", "Pakistani Rupee"),
    ("PLN", "Polish Zloty"),
    ("QAR", "Qatari Riyal"),
    ("RON", "Romanian Leu"),
    ("RUB", "Russian Ruble"),
    ("SAR", "Saudi Riyal"),
    ("SEK", "Swedish Krona"),
    ("SGD", "Singapore Dollar"),
    ("THB", "Thai Baht"),
    ("TND", "Tunisian Dinar"),
    ("TRY", "Turkish Lira"),
    ("TWD", "New Taiwan Dollar"),
    ("TZS", "Tanzanian Shilling"),
    ("UAH", "Ukrainian Hryvnia"),
    ("UGX", "Ugandan Shilling"),
    ("USD", "US Dollar"),
    ("UYU", "Uruguayan Peso"),
    ("UZS", "Uzbekistani Som"),
    ("VES", "Venezuelan Bolivar"),
    ("VND", "Vietnamese Dong"),
    ("ZAR", "South African Rand"),
    ("ZMW", "Zambian Kwacha"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LegSide {
    /// We buy USDT with fiat A (Binance `tradeType: "BUY"`).
    Buy,
    /// We sell USDT for fiat B (Binance `tradeType: "SELL"`).
    Sell,
}

impl LegSide {
    pub fn trade_type(self) -> &'static str {
        match self {
            LegSide::Buy => "BUY",
            LegSide::Sell => "SELL",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "buy" => Some(LegSide::Buy),
            "sell" => Some(LegSide::Sell),
            _ => None,
        }
    }

    pub fn fiat(self, settings: &Settings) -> String {
        match self {
            LegSide::Buy => settings.fiat_a.clone(),
            LegSide::Sell => settings.fiat_b.clone(),
        }
    }

    /// Amount band that applies to this leg, expressed in the leg's own fiat.
    pub fn amount_band(self, settings: &Settings) -> (f64, f64) {
        match self {
            LegSide::Buy => (settings.buy_min_amount, settings.buy_max_amount),
            LegSide::Sell => (settings.sell_min_amount, settings.sell_max_amount),
        }
    }

    pub fn filters<'a>(self, settings: &'a Settings) -> &'a SideFilters {
        match self {
            LegSide::Buy => &settings.buy_filters,
            LegSide::Sell => &settings.sell_filters,
        }
    }

    pub fn favorites<'a>(self, settings: &'a Settings) -> &'a [String] {
        match self {
            LegSide::Buy => &settings.favorite_buy_users,
            LegSide::Sell => &settings.favorite_sell_users,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PublisherFilter {
    Any,
    Merchant,
    User,
}

impl Default for PublisherFilter {
    fn default() -> Self {
        PublisherFilter::Any
    }
}

impl PublisherFilter {
    /// Value passed to Binance's `publisherType` parameter.
    pub fn api_value(self) -> Option<&'static str> {
        match self {
            PublisherFilter::Any => None,
            PublisherFilter::Merchant => Some("merchant"),
            PublisherFilter::User => Some("user"),
        }
    }
}

/// Server- and client-side filters applied to one leg of the trade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SideFilters {
    pub publisher: PublisherFilter,
    /// Minimum 30-day completion rate, 0..1.
    pub min_completion_rate: f64,
    /// Minimum positive-feedback rate, 0..1.
    pub min_positive_rate: f64,
    /// Minimum number of completed 30-day orders.
    pub min_month_orders: u32,
    /// Only keep advertisers seen online within `online_within_secs`.
    pub online_only: bool,
    pub online_within_secs: u64,
    /// Empty means "any payment method".
    pub pay_types: Vec<String>,
}

impl Default for SideFilters {
    fn default() -> Self {
        Self {
            publisher: PublisherFilter::Any,
            min_completion_rate: 0.90,
            min_positive_rate: 0.0,
            min_month_orders: 20,
            online_only: true,
            online_within_secs: 900,
            pay_types: Vec::new(),
        }
    }
}

impl SideFilters {
    pub fn sanitize(&mut self) {
        self.min_completion_rate = clamp01(self.min_completion_rate);
        self.min_positive_rate = clamp01(self.min_positive_rate);
        self.min_month_orders = self.min_month_orders.min(100_000);
        self.online_within_secs = self.online_within_secs.clamp(30, 86_400);
        let mut seen: Vec<String> = Vec::new();
        for p in self.pay_types.iter().map(|p| p.trim()) {
            if !p.is_empty() && !seen.iter().any(|s| s == p) && seen.len() < 40 {
                seen.push(p.to_string());
            }
        }
        self.pay_types = seen;
    }
}

fn clamp01(v: f64) -> f64 {
    if !v.is_finite() {
        0.0
    } else {
        v.clamp(0.0, 1.0)
    }
}

/// Everything the user can configure. Persisted as JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub fiat_a: String,
    pub fiat_b: String,
    /// Alert threshold R, expressed in fiat B per 1 fiat A.
    pub threshold: f64,
    pub refresh_secs: u64,
    pub buy_min_amount: f64,
    pub buy_max_amount: f64,
    pub sell_min_amount: f64,
    pub sell_max_amount: f64,
    pub buy_filters: SideFilters,
    pub sell_filters: SideFilters,
    pub favorite_buy_users: Vec<String>,
    pub favorite_sell_users: Vec<String>,
    pub alert_notification: bool,
    pub alert_sound: bool,
    pub alert_badge: bool,
    pub sound_name: String,
    /// Amount of currency A used in alert copy, e.g. "10,000 AED buys …".
    pub notify_amount: f64,
    /// Pin the mid-market rate instead of using the FX API.
    pub mid_override: Option<f64>,
    /// Flag offers deviating more than this % from the book median.
    pub outlier_pct: f64,
    pub launch_at_login: bool,
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// All-in proportional cost of the round trip, in %: bank/transfer fees,
    /// any Binance fee, FX or card spread you pay on top of the ad price.
    /// The alert compares the rate *after* this cost to the target.
    pub cost_pct: f64,
    /// Fixed cost per round trip, in fiat B (e.g. an incoming-transfer fee).
    pub fixed_cost_b: f64,
    /// A live alert only clears once the net rate falls this many % below the
    /// target, so a rate hovering around the target does not re-notify.
    pub hysteresis_pct: f64,
    /// Only alert when the current executable rate is in the top
    /// (100 - peak_percentile)% of the last `history_days`. 0 disables.
    pub peak_percentile: f64,
    pub history_days: u32,
    /// Skip opportunities that depend on a single advertisement.
    pub require_robust: bool,
    /// While an alert is live, notify again when the net rate improves by this
    /// many % over the last notified rate. 0 disables.
    pub renotify_step_pct: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            fiat_a: "AED".to_string(),
            fiat_b: "MAD".to_string(),
            threshold: 2.75,
            refresh_secs: 15,
            buy_min_amount: 1_000.0,
            buy_max_amount: 50_000.0,
            sell_min_amount: 5_000.0,
            sell_max_amount: 100_000.0,
            buy_filters: SideFilters::default(),
            sell_filters: SideFilters::default(),
            favorite_buy_users: Vec::new(),
            favorite_sell_users: Vec::new(),
            alert_notification: true,
            alert_sound: true,
            alert_badge: true,
            sound_name: "Glass".to_string(),
            notify_amount: 10_000.0,
            mid_override: None,
            outlier_pct: 3.0,
            launch_at_login: true,
            theme: "system".to_string(),
            cost_pct: 0.0,
            fixed_cost_b: 0.0,
            hysteresis_pct: 0.15,
            peak_percentile: 90.0,
            history_days: 30,
            require_robust: true,
            renotify_step_pct: 0.5,
        }
    }
}

impl Settings {
    pub fn validate(mut self) -> Result<Settings, String> {
        self.fiat_a = normalize_fiat(&self.fiat_a)
            .ok_or_else(|| "Currency A must be a 3-letter code".to_string())?;
        self.fiat_b = normalize_fiat(&self.fiat_b)
            .ok_or_else(|| "Currency B must be a 3-letter code".to_string())?;
        if self.fiat_a == self.fiat_b {
            return Err("Currencies A and B must be different".to_string());
        }
        if !self.threshold.is_finite() || self.threshold <= 0.0 {
            return Err("Alert threshold must be a positive number".to_string());
        }
        self.refresh_secs = self.refresh_secs.clamp(5, 600);

        for (label, value) in [
            ("Buy minimum", self.buy_min_amount),
            ("Buy maximum", self.buy_max_amount),
            ("Sell minimum", self.sell_min_amount),
            ("Sell maximum", self.sell_max_amount),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(format!("{label} amount must be zero or positive"));
            }
        }
        if self.buy_max_amount > 0.0 && self.buy_max_amount < self.buy_min_amount {
            return Err("Buy maximum must be greater than or equal to the minimum".to_string());
        }
        if self.sell_max_amount > 0.0 && self.sell_max_amount < self.sell_min_amount {
            return Err("Sell maximum must be greater than or equal to the minimum".to_string());
        }

        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".to_string();
        }
        if !SOUNDS.contains(&self.sound_name.as_str()) {
            self.sound_name = "Glass".to_string();
        }
        if !self.notify_amount.is_finite() || self.notify_amount <= 0.0 {
            self.notify_amount = 10_000.0;
        }
        if !self.outlier_pct.is_finite() {
            self.outlier_pct = 3.0;
        }
        self.outlier_pct = self.outlier_pct.clamp(0.0, 50.0);
        if let Some(mid) = self.mid_override {
            if !mid.is_finite() || mid <= 0.0 {
                self.mid_override = None;
            }
        }
        self.cost_pct = finite_or(self.cost_pct, 0.0).clamp(0.0, 20.0);
        self.fixed_cost_b = finite_or(self.fixed_cost_b, 0.0).max(0.0);
        self.hysteresis_pct = finite_or(self.hysteresis_pct, 0.15).clamp(0.0, 5.0);
        self.peak_percentile = finite_or(self.peak_percentile, 90.0).clamp(0.0, 99.0);
        self.history_days = self.history_days.clamp(1, crate::history::MAX_DAYS);
        self.renotify_step_pct = finite_or(self.renotify_step_pct, 0.5).clamp(0.0, 10.0);
        self.buy_filters.sanitize();
        self.sell_filters.sanitize();
        self.favorite_buy_users.retain(|u| !u.trim().is_empty());
        self.favorite_sell_users.retain(|u| !u.trim().is_empty());
        self.favorite_buy_users.dedup();
        self.favorite_sell_users.dedup();
        Ok(self)
    }
}

/// The subset of settings a phone controls on its server monitor.
///
/// Theme, menu-bar badge, launch-at-login and the macOS sound name stay local to
/// each installation. Notifications on the phone are a single on/off switch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteSettings {
    pub fiat_a: String,
    pub fiat_b: String,
    pub threshold: f64,
    pub refresh_secs: u64,
    pub buy_min_amount: f64,
    pub buy_max_amount: f64,
    pub sell_min_amount: f64,
    pub sell_max_amount: f64,
    pub buy_filters: SideFilters,
    pub sell_filters: SideFilters,
    pub favorite_buy_users: Vec<String>,
    pub favorite_sell_users: Vec<String>,
    pub alert_notification: bool,
    pub alert_sound: bool,
    pub notify_amount: f64,
    pub mid_override: Option<f64>,
    pub outlier_pct: f64,
    pub cost_pct: f64,
    pub fixed_cost_b: f64,
    pub hysteresis_pct: f64,
    pub peak_percentile: f64,
    pub history_days: u32,
    pub require_robust: bool,
    pub renotify_step_pct: f64,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self::from(&Settings::default())
    }
}

impl From<&Settings> for RemoteSettings {
    fn from(settings: &Settings) -> Self {
        Self {
            fiat_a: settings.fiat_a.clone(),
            fiat_b: settings.fiat_b.clone(),
            threshold: settings.threshold,
            refresh_secs: settings.refresh_secs,
            buy_min_amount: settings.buy_min_amount,
            buy_max_amount: settings.buy_max_amount,
            sell_min_amount: settings.sell_min_amount,
            sell_max_amount: settings.sell_max_amount,
            buy_filters: settings.buy_filters.clone(),
            sell_filters: settings.sell_filters.clone(),
            favorite_buy_users: settings.favorite_buy_users.clone(),
            favorite_sell_users: settings.favorite_sell_users.clone(),
            alert_notification: settings.alert_notification,
            alert_sound: settings.alert_sound,
            notify_amount: settings.notify_amount,
            mid_override: settings.mid_override,
            outlier_pct: settings.outlier_pct,
            cost_pct: settings.cost_pct,
            fixed_cost_b: settings.fixed_cost_b,
            hysteresis_pct: settings.hysteresis_pct,
            peak_percentile: settings.peak_percentile,
            history_days: settings.history_days,
            require_robust: settings.require_robust,
            renotify_step_pct: settings.renotify_step_pct,
        }
    }
}

impl RemoteSettings {
    /// Copy the remote fields over a base (desktop) configuration, leaving
    /// local-only fields such as theme and sound name untouched.
    pub fn apply_to(&self, base: &Settings) -> Settings {
        let mut settings = base.clone();
        settings.fiat_a = self.fiat_a.clone();
        settings.fiat_b = self.fiat_b.clone();
        settings.threshold = self.threshold;
        settings.refresh_secs = self.refresh_secs;
        settings.buy_min_amount = self.buy_min_amount;
        settings.buy_max_amount = self.buy_max_amount;
        settings.sell_min_amount = self.sell_min_amount;
        settings.sell_max_amount = self.sell_max_amount;
        settings.buy_filters = self.buy_filters.clone();
        settings.sell_filters = self.sell_filters.clone();
        settings.favorite_buy_users = self.favorite_buy_users.clone();
        settings.favorite_sell_users = self.favorite_sell_users.clone();
        settings.alert_notification = self.alert_notification;
        settings.alert_sound = self.alert_sound;
        settings.notify_amount = self.notify_amount;
        settings.mid_override = self.mid_override;
        settings.outlier_pct = self.outlier_pct;
        settings.cost_pct = self.cost_pct;
        settings.fixed_cost_b = self.fixed_cost_b;
        settings.hysteresis_pct = self.hysteresis_pct;
        settings.peak_percentile = self.peak_percentile;
        settings.history_days = self.history_days;
        settings.require_robust = self.require_robust;
        settings.renotify_step_pct = self.renotify_step_pct;
        settings
    }

    /// Validate by applying to defaults, so server-side checks match the
    /// desktop's `Settings::validate` exactly.
    pub fn validate(self) -> Result<Settings, String> {
        self.apply_to(&Settings::default()).validate()
    }
}

fn default_true() -> bool {
    true
}

fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Fiat B actually received for `amount_a` of fiat A at gross cross rate `j`,
/// after the configured proportional and fixed costs.
pub fn net_received(settings: &Settings, j: f64, amount_a: f64) -> f64 {
    amount_a * j * (1.0 - settings.cost_pct / 100.0) - settings.fixed_cost_b
}

/// Net rate (fiat B per fiat A, after costs) at a given trade size.
pub fn net_rate(settings: &Settings, j: f64, amount_a: f64) -> f64 {
    if amount_a <= 0.0 {
        return j * (1.0 - settings.cost_pct / 100.0);
    }
    net_received(settings, j, amount_a) / amount_a
}

pub fn normalize_fiat(raw: &str) -> Option<String> {
    let code = raw.trim().to_ascii_uppercase();
    if code.len() == 3 && code.chars().all(|c| c.is_ascii_alphabetic()) {
        Some(code)
    } else {
        None
    }
}

/// A single P2P advertisement, already normalised out of Binance's string-heavy JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub adv_no: String,
    pub user_no: String,
    pub nickname: String,
    /// `user` or `merchant`.
    pub user_type: String,
    pub user_identity: String,
    /// 30-day completion rate, 0..1.
    pub completion_rate: f64,
    /// 30-day positive feedback rate, 0..1.
    pub positive_rate: f64,
    pub month_orders: i64,
    /// Seconds since the advertiser was last active.
    pub active_secs: i64,
    pub price: f64,
    pub min_amount: f64,
    pub max_amount: f64,
    pub available_usdt: f64,
    pub pay_types: Vec<String>,
    pub pay_time_limit: u32,
    pub is_favorite: bool,
    /// Price is far away from the rest of the book page (likely bait/stale ad).
    pub suspicious: bool,
}

/// One side of the cross trade, as shown in the popup.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegView {
    pub side: LegSide,
    pub fiat: String,
    pub best: Option<Offer>,
    pub offers: Vec<Offer>,
    /// Offers returned by Binance for this page.
    pub fetched: usize,
    /// Offers that survived the filters.
    pub passed: usize,
    /// Total offers Binance reports for this fiat/trade type.
    pub total: i64,
    pub error: Option<String>,
    /// Payment methods observed on this page.
    pub pay_methods: Vec<String>,
}

/// What is actually executable once both legs' limits are intersected.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Feasible {
    pub ok: bool,
    pub reason: String,
    pub usdt_min: f64,
    pub usdt_max: f64,
    pub a_min: f64,
    pub a_max: f64,
    pub b_min: f64,
    pub b_max: f64,
}

impl Feasible {
    pub fn none(reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            reason: reason.into(),
            usdt_min: 0.0,
            usdt_max: 0.0,
            a_min: 0.0,
            a_max: 0.0,
            b_min: 0.0,
            b_max: 0.0,
        }
    }
}

/// A complete picture of the market at one poll, pushed to the UI and the tray.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub ts: i64,
    pub rev: u64,
    pub fiat_a: String,
    pub fiat_b: String,
    pub buy: LegView,
    pub sell: LegView,
    /// Implied cross rate: B per A, before costs (best executable pair).
    pub j: Option<f64>,
    /// Rate after the configured costs, at the quoted trade size. This is what
    /// the alert compares with the target.
    #[serde(default)]
    pub j_net: Option<f64>,
    /// Trade size (fiat A) `j_net` was computed at.
    #[serde(default)]
    pub quote_amount: f64,
    /// Share (0..100) of the last `history_days` executable rates at or below `j`.
    #[serde(default)]
    pub percentile: Option<f64>,
    /// Gross rate at the configured peak percentile (the "top decile starts
    /// here" line); `None` while history is too short.
    #[serde(default)]
    pub peak_rate: Option<f64>,
    /// Hours of history behind `percentile`.
    #[serde(default)]
    pub history_hours: f64,
    /// Whether the peak signal is satisfied (always true when disabled or
    /// while history is still being collected).
    #[serde(default = "default_true")]
    pub peak_ok: bool,
    /// Worst case of the best remaining pair if either chosen ad disappears.
    pub j_second: Option<f64>,
    /// True when the opportunity depends on a single advertisement.
    pub fragile: bool,
    pub threshold: f64,
    pub mid: Option<f64>,
    /// `err-api`, `manual` or `unavailable`.
    pub mid_source: String,
    pub mid_age_secs: i64,
    /// (j / mid - 1) * 100.
    pub spread_pct: Option<f64>,
    pub alert_active: bool,
    pub alert_since: Option<i64>,
    pub alert_count: u32,
    pub feasible: Feasible,
    /// Net rate >= threshold, regardless of size feasibility.
    pub rate_met: bool,
    pub stale: bool,
    pub error: Option<String>,
    pub next_poll_ms: i64,
    pub refresh_secs: u64,
    pub alert_badge: bool,
    pub alert_sound: bool,
    pub alert_notification: bool,
    pub sound_name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FiatInfo {
    pub code: String,
    pub name: String,
}

pub fn fiat_list() -> Vec<FiatInfo> {
    FIATS
        .iter()
        .map(|(code, name)| FiatInfo {
            code: (*code).to_string(),
            name: (*name).to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Desktop settings files are JSON with these exact camelCase keys. Moving
    /// the type into the core must not silently rename or drop fields.
    #[test]
    fn settings_json_shape_is_stable() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "alertBadge",
                "alertNotification",
                "alertSound",
                "buyFilters",
                "buyMaxAmount",
                "buyMinAmount",
                "costPct",
                "favoriteBuyUsers",
                "favoriteSellUsers",
                "fiatA",
                "fiatB",
                "fixedCostB",
                "historyDays",
                "hysteresisPct",
                "launchAtLogin",
                "midOverride",
                "notifyAmount",
                "outlierPct",
                "peakPercentile",
                "refreshSecs",
                "renotifyStepPct",
                "requireRobust",
                "sellFilters",
                "sellMaxAmount",
                "sellMinAmount",
                "soundName",
                "theme",
                "threshold",
            ]
        );
        assert_eq!(value["fiatA"], "AED");
        assert_eq!(value["fiatB"], "MAD");
        assert_eq!(value["buyFilters"]["minCompletionRate"], 0.9);
    }

    #[test]
    fn remote_settings_exclude_local_controls() {
        let value = serde_json::to_value(RemoteSettings::default()).unwrap();
        let object = value.as_object().unwrap();
        for local in ["theme", "launchAtLogin", "soundName", "alertBadge"] {
            assert!(!object.contains_key(local), "{local} must stay local");
        }
        assert!(object.contains_key("alertNotification"));
        assert!(object.contains_key("alertSound"));
        assert!(object.contains_key("midOverride"));

        // Round-tripping preserves the local fields on the host.
        let base = Settings {
            theme: "dark".into(),
            sound_name: "Hero".into(),
            launch_at_login: true,
            ..Settings::default()
        };
        let remote = RemoteSettings {
            threshold: 3.1,
            fiat_b: "USD".into(),
            ..RemoteSettings::default()
        };
        let applied = remote.apply_to(&base);
        assert_eq!(applied.theme, "dark");
        assert_eq!(applied.sound_name, "Hero");
        assert!(applied.launch_at_login);
        assert_eq!(applied.threshold, 3.1);
        assert_eq!(applied.fiat_b, "USD");
    }

    #[test]
    fn remote_settings_use_the_same_validation() {
        let bad = RemoteSettings {
            fiat_a: "AED".into(),
            fiat_b: "AED".into(),
            ..RemoteSettings::default()
        };
        assert!(bad.validate().is_err());

        let good = RemoteSettings::default().validate().unwrap();
        assert_eq!(good.fiat_a, "AED");
        assert_eq!(good.fiat_b, "MAD");
    }
}
