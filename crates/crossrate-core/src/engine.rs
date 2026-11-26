//! The polling engine: fetch both legs, filter, compute the cross rate, and
//! apply alert transitions.
//!
//! Hosts (the macOS app and the monitoring service) own their loops, revision
//! checks, persistence and notification delivery; this module owns the market
//! math and the crossing state machine.

use crate::binance::{self, Query};
use crate::filters;
use crate::fx::{self, FxState};
use crate::model::*;
use crate::util::{fmt_amount_compact, fmt_rate, now_ms};
use serde::{Deserialize, Serialize};

/// Offers kept per leg for pair matching (the UI renders the best few).
const MAX_CANDIDATES: usize = 40;

/// Alert bookkeeping so we notify once per crossing.
///
/// Persisted by the server between restarts, so a restart of the process must
/// not re-arm a crossing that was already notified.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AlertState {
    pub active: bool,
    pub since: Option<i64>,
    pub count: u32,
}

impl AlertState {
    /// Apply one successful poll. Returns `true` only for the transition from
    /// "not alerting" to "alerting", which is the one moment a notification is
    /// due.
    ///
    /// A missing tradable size blocks a *new* alert, but a live alert only
    /// clears when the rate itself drops below target; otherwise a momentarily
    /// thin book would re-arm and re-notify.
    pub fn transition(&mut self, now: i64, rate_met: bool, size_ok: bool) -> bool {
        let was_active = self.active;
        let active = rate_met && (size_ok || was_active);
        if active && !was_active {
            self.since = Some(now);
            self.count = self.count.saturating_add(1);
        }
        if !active {
            self.since = None;
        }
        self.active = active;
        active && !was_active
    }
}

/// Raw result of one network poll, before alert state is applied.
#[derive(Debug, Clone)]
pub struct PollData {
    pub fx: FxState,
    pub buy: LegView,
    pub sell: LegView,
    pub mid: Option<f64>,
    pub mid_source: String,
    pub mid_age: i64,
}

impl PollData {
    pub fn failed(&self) -> bool {
        classify_poll(&self.buy, &self.sell) == PollOutcome::Failed
    }
}

/// Result of applying alert state to a poll.
#[derive(Debug, Clone)]
pub struct PollResult {
    pub snapshot: Snapshot,
    pub fresh_alert: bool,
}

/// Fetch FX and both P2P legs concurrently, then choose the tradable pair.
pub async fn fetch_market(
    client: &reqwest::Client,
    settings: &Settings,
    fx_state: &FxState,
) -> PollData {
    let (fx_after, mid, mid_source, mid_age) = fx::resolve(
        client,
        fx_state,
        &settings.fiat_a,
        &settings.fiat_b,
        settings.mid_override,
    )
    .await;

    let (buy_view, sell_view, ) = tokio::join!(
        fetch_leg(client, settings, LegSide::Buy),
        fetch_leg(client, settings, LegSide::Sell)
    );
    let (buy, sell) = resolve_pair(buy_view, sell_view, settings);

    PollData {
        fx: fx_after,
        buy,
        sell,
        mid,
        mid_source,
        mid_age,
    }
}

/// Compose a snapshot and apply the alert transition.
///
/// `previous` is the last good snapshot. On a failed poll it is merged in so the
/// UI keeps truthful numbers with their original timestamp, and the alert state
/// is left untouched: unknown data neither arms nor clears an alert.
#[allow(clippy::too_many_arguments)]
pub fn finish_poll(
    settings: &Settings,
    rev: u64,
    data: PollData,
    now: i64,
    next_poll_ms: i64,
    previous: Option<&Snapshot>,
    alert: &mut AlertState,
) -> PollResult {
    let failed = data.failed();
    let mut snapshot = compose(
        settings,
        rev,
        data.buy,
        data.sell,
        data.mid,
        data.mid_source,
        data.mid_age,
        next_poll_ms,
        now,
    );

    let fresh_alert = if failed {
        snapshot.stale = true;
        merge_stale(&mut snapshot, previous);
        snapshot.alert_active = alert.active;
        snapshot.alert_since = alert.since;
        snapshot.alert_count = alert.count;
        false
    } else {
        let fresh = alert.transition(now, snapshot.rate_met, snapshot.feasible.ok);
        snapshot.alert_active = alert.active;
        snapshot.alert_since = alert.since;
        snapshot.alert_count = alert.count;
        fresh
    };

    PollResult {
        snapshot,
        fresh_alert,
    }
}

pub async fn fetch_leg(client: &reqwest::Client, settings: &Settings, side: LegSide) -> LegView {
    let side_filters = side.filters(settings);
    let favorites = side.favorites(settings);
    let band = side.amount_band(settings);
    let fiat = side.fiat(settings);

    let mut page = 1u32;
    let mut fetched = 0usize;
    let mut total = 0i64;
    let mut pay_methods: Vec<String> = Vec::new();
    let mut collected: Vec<Offer> = Vec::new();
    let mut error: Option<String> = None;

    loop {
        let query = Query {
            fiat: &fiat,
            side,
            page,
            rows: PAGE_ROWS,
            publisher: side_filters.publisher,
            pay_types: &side_filters.pay_types,
            favorites,
            outlier_pct: settings.outlier_pct,
        };
        match binance::search(client, &query).await {
            Ok(raw) => {
                total = raw.total;
                fetched += raw.offers.len();
                if pay_methods.is_empty() {
                    pay_methods = raw.pay_methods;
                }
                let mut kept = filters::apply(raw.offers, side, side_filters, band);
                let want_more =
                    kept.is_empty() && total > (page * PAGE_ROWS) as i64 && page < 3;
                collected.append(&mut kept);
                if want_more {
                    page += 1;
                    continue;
                }
                break;
            }
            Err(err) => {
                error = Some(err);
                break;
            }
        }
    }

    if collected.len() > 1 {
        filters::sort(&mut collected, side);
        filters::dedupe_by_user(&mut collected);
    }

    // Keep a deeper candidate set than the UI shows: the best individually
    // priced ads are not always the ones that can be paired at a tradable size.
    let passed = collected.len();
    let best = collected.first().cloned();
    let offers: Vec<Offer> = collected.into_iter().take(MAX_CANDIDATES).collect();

    LegView {
        side,
        fiat,
        best,
        offers,
        fetched,
        passed,
        total,
        error,
        pay_methods,
    }
}

/// The cheapest buy ad and the most expensive sell ad are not necessarily
/// tradable at the same size. Pick the pair with the best cross rate whose
/// advertised limits actually overlap, so the headline rate is actionable.
pub fn resolve_pair(mut buy: LegView, mut sell: LegView, settings: &Settings) -> (LegView, LegView) {
    let mut best: Option<(usize, usize, f64)> = None;

    for (bi, buy_offer) in buy.offers.iter().enumerate() {
        if buy_offer.price <= 0.0 {
            continue;
        }
        for (si, sell_offer) in sell.offers.iter().enumerate() {
            if sell_offer.price <= 0.0 {
                continue;
            }
            if !filters::feasibility(buy_offer, sell_offer, settings).ok {
                continue;
            }
            let j = sell_offer.price / buy_offer.price;
            if best.map_or(true, |(_, _, current)| j > current) {
                best = Some((bi, si, j));
            }
        }
    }

    if let Some((bi, si, _)) = best {
        if let Some(offer) = buy.offers.get(bi).cloned() {
            buy.best = Some(offer);
        }
        if let Some(offer) = sell.offers.get(si).cloned() {
            sell.best = Some(offer);
        }
    }

    (buy, sell)
}

/// Whether a poll produced usable numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollOutcome {
    Ok,
    /// Unknown data: an error, or nothing came back at all.
    Failed,
}

/// A leg that errored — or a completely empty response — means "unknown", not
/// "rate below target". Filters rejecting every advertisement is NOT a failure:
/// that is a valid market state and must clear the headline rate honestly.
pub fn classify_poll(buy: &LegView, sell: &LegView) -> PollOutcome {
    if buy.error.is_some() || sell.error.is_some() {
        return PollOutcome::Failed;
    }
    if buy.fetched == 0 && sell.fetched == 0 {
        return PollOutcome::Failed;
    }
    PollOutcome::Ok
}

/// Carry the last good market into a failed poll, but only for the same pair,
/// and keep its original timestamp so "updated Xs ago" stays truthful.
pub fn merge_stale(snapshot: &mut Snapshot, previous: Option<&Snapshot>) {
    let Some(previous) = previous else {
        return;
    };
    if previous.fiat_a != snapshot.fiat_a
        || previous.fiat_b != snapshot.fiat_b
        || previous.j.is_none()
    {
        return;
    }

    snapshot.buy = previous.buy.clone();
    snapshot.sell = previous.sell.clone();
    snapshot.j = previous.j;
    snapshot.j_second = previous.j_second;
    snapshot.fragile = previous.fragile;
    snapshot.feasible = previous.feasible.clone();
    snapshot.rate_met = previous.rate_met;
    snapshot.spread_pct = previous.spread_pct;
    snapshot.ts = previous.ts;
}

#[allow(clippy::too_many_arguments)]
pub fn compose(
    settings: &Settings,
    rev: u64,
    buy: LegView,
    sell: LegView,
    mid: Option<f64>,
    mid_source: String,
    mid_age: i64,
    next_poll_ms: i64,
    now: i64,
) -> Snapshot {
    let best_buy = buy.best.clone();
    let best_sell = sell.best.clone();

    let (j, feasible, rate_met, alert_active, fragile, j_second) =
        match (best_buy.as_ref(), best_sell.as_ref()) {
            (Some(buy_offer), Some(sell_offer)) => {
                let j = sell_offer.price / buy_offer.price;
                let feasible = filters::feasibility(buy_offer, sell_offer, settings);
                let rate_met = j >= settings.threshold;
                let alert_active = rate_met && feasible.ok;
                let (j_second, fragile) =
                    runner_up(&buy, &sell, settings, settings.threshold, alert_active);
                (
                    Some(j),
                    feasible,
                    rate_met,
                    alert_active,
                    fragile,
                    j_second,
                )
            }
            _ => (
                None,
                Feasible::none("Waiting for matching offers on both legs"),
                false,
                false,
                false,
                None,
            ),
        };

    let spread_pct = match (j, mid) {
        (Some(j), Some(mid)) if mid > 0.0 => Some((j / mid - 1.0) * 100.0),
        _ => None,
    };

    let error = match (&buy.error, &sell.error) {
        (Some(a), Some(b)) => Some(format!("{a} · {b}")),
        (Some(a), None) => Some(a.clone()),
        (None, Some(b)) => Some(b.clone()),
        (None, None) => None,
    };

    Snapshot {
        ts: now,
        rev,
        fiat_a: settings.fiat_a.clone(),
        fiat_b: settings.fiat_b.clone(),
        buy,
        sell,
        j,
        j_second,
        fragile,
        threshold: settings.threshold,
        mid,
        mid_source,
        mid_age_secs: mid_age,
        spread_pct,
        alert_active,
        alert_since: None,
        alert_count: 0,
        feasible,
        rate_met,
        stale: false,
        error,
        next_poll_ms,
        refresh_secs: settings.refresh_secs,
        alert_badge: settings.alert_badge,
        alert_sound: settings.alert_sound,
        alert_notification: settings.alert_notification,
        sound_name: settings.sound_name.clone(),
    }
}

/// Best achievable cross rate if the single top offer disappears on either side.
fn runner_up(
    buy: &LegView,
    sell: &LegView,
    settings: &Settings,
    threshold: f64,
    active: bool,
) -> (Option<f64>, bool) {
    // `best` may not be offers[0] after resolve_pair(), so locate the actual
    // pair members and take the next advertisement on each side.
    let index_of = |leg: &LegView| {
        leg.best
            .as_ref()
            .and_then(|best| leg.offers.iter().position(|offer| offer.adv_no == best.adv_no))
            .unwrap_or(0)
    };
    let (buy_index, sell_index) = (index_of(buy), index_of(sell));

    let buy_top = buy.offers.get(buy_index);
    let buy_next = buy.offers.get(buy_index + 1);
    let sell_top = sell.offers.get(sell_index);
    let sell_next = sell.offers.get(sell_index + 1);

    // Only count an alternative that could actually be executed; a cheaper ad
    // whose limits cannot meet the counterparty is not a real fallback.
    let mut alternatives: Vec<f64> = Vec::new();
    if let (Some(buy_top), Some(sell_next)) = (buy_top, sell_next) {
        if filters::feasibility(buy_top, sell_next, settings).ok {
            alternatives.push(sell_next.price / buy_top.price);
        }
    }
    if let (Some(buy_next), Some(sell_top)) = (buy_next, sell_top) {
        if filters::feasibility(buy_next, sell_top, settings).ok {
            alternatives.push(sell_top.price / buy_next.price);
        }
    }

    let best_alternative = alternatives
        .into_iter()
        .filter(|value| value.is_finite() && *value > 0.0)
        .reduce(f64::max);

    // Only call it fragile when we actually know of an alternative that drops
    // below R. With a single ad per leg we have no evidence either way.
    let fragile = active && best_alternative.is_some_and(|alt| alt < threshold);
    (best_alternative, fragile)
}

/// One-line diagnostic summary used by both host loops.
pub fn summarize(snapshot: &Snapshot) -> String {
    format!(
        "{}→{} j={} R={} buy={}({}/{}) sell={}({}/{}) alert={}{}{}{}{}",
        snapshot.fiat_a,
        snapshot.fiat_b,
        snapshot.j.map(fmt_rate).unwrap_or_else(|| "-".into()),
        fmt_rate(snapshot.threshold),
        snapshot
            .buy
            .best
            .as_ref()
            .map(|o| fmt_rate(o.price))
            .unwrap_or_else(|| "-".into()),
        snapshot.buy.passed,
        snapshot.buy.total,
        snapshot
            .sell
            .best
            .as_ref()
            .map(|o| fmt_rate(o.price))
            .unwrap_or_else(|| "-".into()),
        snapshot.sell.passed,
        snapshot.sell.total,
        snapshot.alert_active,
        if snapshot.stale { " stale" } else { "" },
        if snapshot.fragile { " fragile" } else { "" },
        if snapshot.feasible.ok {
            format!(
                " size={}-{}USDT",
                fmt_amount_compact(snapshot.feasible.usdt_min),
                fmt_amount_compact(snapshot.feasible.usdt_max)
            )
        } else {
            format!(" nosize=\"{}\"", snapshot.feasible.reason)
        },
        match &snapshot.error {
            Some(err) => format!(" error={err}"),
            None => String::new(),
        }
    )
}

/// Milliseconds since the Unix epoch.
pub fn timestamp_ms() -> i64 {
    now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(user: &str, price: f64) -> Offer {
        Offer {
            adv_no: format!("adv-{user}"),
            user_no: user.to_string(),
            nickname: user.to_string(),
            user_type: "merchant".to_string(),
            user_identity: "MASS_MERCHANT".to_string(),
            completion_rate: 0.99,
            positive_rate: 0.98,
            month_orders: 500,
            active_secs: 30,
            price,
            min_amount: 100.0,
            max_amount: 100_000.0,
            available_usdt: 100_000.0,
            pay_types: vec!["BANK".to_string()],
            pay_time_limit: 15,
            is_favorite: false,
            suspicious: false,
        }
    }

    fn leg(side: LegSide, fiat: &str, offers: Vec<Offer>) -> LegView {
        LegView {
            side,
            fiat: fiat.to_string(),
            best: offers.first().cloned(),
            passed: offers.len(),
            fetched: offers.len(),
            offers,
            total: 10,
            error: None,
            pay_methods: vec!["BANK".to_string()],
        }
    }

    fn settings() -> Settings {
        Settings {
            threshold: 2.75,
            buy_min_amount: 100.0,
            buy_max_amount: 50_000.0,
            sell_min_amount: 100.0,
            sell_max_amount: 100_000.0,
            ..Settings::default()
        }
    }

    #[test]
    fn computes_cross_rate_and_alert() {
        let s = settings();
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]);
        let snap = compose(&s, 1, buy, sell, Some(2.726018), "manual".into(), 0, 0, 0);
        let j = snap.j.unwrap();
        assert!((j - 2.940379).abs() < 1e-5, "j={j}");
        assert!(snap.rate_met);
        assert!(snap.alert_active);
        assert!(!snap.fragile);
        let spread = snap.spread_pct.unwrap();
        assert!(spread > 7.0 && spread < 9.0, "spread={spread}");
    }

    #[test]
    fn alert_clears_below_threshold() {
        let s = settings();
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.10)]);
        let snap = compose(&s, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        assert!(!snap.rate_met);
        assert!(!snap.alert_active);
        assert!(snap.mid.is_none());
        assert!(snap.spread_pct.is_none());
    }

    #[test]
    fn missing_leg_means_no_alert() {
        let s = settings();
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![]);
        let snap = compose(&s, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        assert!(snap.j.is_none());
        assert!(!snap.alert_active);
        assert!(!snap.feasible.ok);
    }

    #[test]
    fn detects_fragile_alert() {
        let s = settings();
        // 10.85/3.60 = 3.01 (alerting) but every alternative pair falls below R:
        // 9.80/3.60 = 2.72 and 10.85/4.20 = 2.58.
        let buy = leg(
            LegSide::Buy,
            "AED",
            vec![offer("b1", 3.60), offer("b2", 4.20)],
        );
        let sell = leg(
            LegSide::Sell,
            "MAD",
            vec![offer("s1", 10.85), offer("s2", 9.80)],
        );
        let snap = compose(&s, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        assert!(snap.j.unwrap() > 2.75);
        assert!(snap.fragile);
        let alt = snap.j_second.unwrap();
        assert!(alt < 2.75, "alt={alt}");
    }

    #[test]
    fn not_fragile_without_alternatives() {
        let s = settings();
        // One ad per leg: no runner-up evidence, so we do not claim fragility.
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]);
        let snap = compose(&s, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        assert!(snap.alert_active);
        assert!(snap.j_second.is_none());
        assert!(!snap.fragile);
    }

    #[test]
    fn alert_requires_executable_size() {
        let mut s = settings();
        s.buy_max_amount = 500.0; // max 135 USDT at 3.69
        s.sell_min_amount = 50_000.0; // min ~4608 USDT at 10.85
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]);
        let snap = compose(&s, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        assert!(snap.rate_met);
        assert!(!snap.feasible.ok);
        assert!(!snap.alert_active);
    }

    /// The frontend and the tray depend on this camelCase shape.
    #[test]
    fn snapshot_json_shape_is_stable() {
        let s = settings();
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]);
        let snap = compose(&s, 1, buy, sell, Some(2.726), "manual".into(), 0, 0, 0);

        let value = serde_json::to_value(&snap).unwrap();
        let mut keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "alertActive",
                "alertBadge",
                "alertCount",
                "alertNotification",
                "alertSince",
                "alertSound",
                "buy",
                "error",
                "feasible",
                "fiatA",
                "fiatB",
                "fragile",
                "j",
                "jSecond",
                "mid",
                "midAgeSecs",
                "midSource",
                "nextPollMs",
                "rateMet",
                "refreshSecs",
                "rev",
                "sell",
                "soundName",
                "spreadPct",
                "stale",
                "threshold",
                "ts",
            ]
        );
        assert_eq!(value["buy"]["side"], "buy");
        assert_eq!(value["buy"]["best"]["advNo"], "adv-b1");
        assert!(value["feasible"]["usdtMin"].as_f64().unwrap() > 0.0);
    }
}

#[cfg(test)]
mod pair_tests {
    use super::*;

    fn offer(user: &str, price: f64, min: f64, max: f64) -> Offer {
        Offer {
            adv_no: format!("adv-{user}"),
            user_no: user.to_string(),
            nickname: user.to_string(),
            user_type: "merchant".to_string(),
            user_identity: "MASS_MERCHANT".to_string(),
            completion_rate: 0.99,
            positive_rate: 0.98,
            month_orders: 500,
            active_secs: 30,
            price,
            min_amount: min,
            max_amount: max,
            available_usdt: 100_000.0,
            pay_types: vec!["BANK".to_string()],
            pay_time_limit: 15,
            is_favorite: false,
            suspicious: false,
        }
    }

    fn leg(side: LegSide, offers: Vec<Offer>) -> LegView {
        LegView {
            side,
            fiat: if side == LegSide::Buy { "AED".into() } else { "MAD".into() },
            best: offers.first().cloned(),
            passed: offers.len(),
            fetched: offers.len(),
            offers,
            total: 10,
            error: None,
            pay_methods: vec![],
        }
    }

    fn settings() -> Settings {
        Settings {
            buy_min_amount: 100.0,
            buy_max_amount: 50_000.0,
            sell_min_amount: 100.0,
            sell_max_amount: 100_000.0,
            ..Settings::default()
        }
    }

    #[test]
    fn skips_cheapest_ad_when_it_cannot_be_paired() {
        let s = settings();
        // Cheapest AED ad only trades 100–105 AED (~29 USDT) — too small for the
        // MAD seller, who needs at least ~1834 USDT.
        let cheap = offer("cheap", 3.60, 100.0, 105.0);
        let wide = offer("wide", 3.70, 1_000.0, 50_000.0);
        let seller = offer("seller", 10.90, 20_000.0, 100_000.0);

        let (buy, sell) = resolve_pair(
            leg(LegSide::Buy, vec![cheap, wide]),
            leg(LegSide::Sell, vec![seller]),
            &s,
        );

        assert_eq!(buy.best.as_ref().unwrap().nickname, "wide");
        assert_eq!(sell.best.as_ref().unwrap().nickname, "seller");
        let f = filters::feasibility(buy.best.as_ref().unwrap(), sell.best.as_ref().unwrap(), &s);
        assert!(f.ok, "{}", f.reason);
    }

    #[test]
    fn keeps_top_offers_when_they_pair_up() {
        let s = settings();
        let buy = leg(LegSide::Buy, vec![offer("b1", 3.69, 1_000.0, 50_000.0)]);
        let sell = leg(LegSide::Sell, vec![offer("s1", 10.85, 5_000.0, 100_000.0)]);
        let (buy, sell) = resolve_pair(buy, sell, &s);
        assert_eq!(buy.best.as_ref().unwrap().nickname, "b1");
        assert_eq!(sell.best.as_ref().unwrap().nickname, "s1");
    }

    #[test]
    fn falls_back_to_headline_offers_when_nothing_is_tradable() {
        let s = settings();
        let buy = leg(LegSide::Buy, vec![offer("b1", 3.69, 10.0, 20.0)]);
        let sell = leg(LegSide::Sell, vec![offer("s1", 10.85, 90_000.0, 100_000.0)]);
        let (buy, sell) = resolve_pair(buy, sell, &s);
        // Best offers are still reported, and feasibility will explain the gap.
        assert!(buy.best.is_some());
        assert!(sell.best.is_some());
        let f = filters::feasibility(buy.best.as_ref().unwrap(), sell.best.as_ref().unwrap(), &s);
        assert!(!f.ok);
    }
}

#[cfg(test)]
mod poll_tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            threshold: 2.75,
            buy_min_amount: 100.0,
            buy_max_amount: 50_000.0,
            sell_min_amount: 100.0,
            sell_max_amount: 100_000.0,
            ..Settings::default()
        }
    }

    fn offer(price: f64) -> Offer {
        Offer {
            adv_no: "a".into(),
            user_no: "u".into(),
            nickname: "n".into(),
            user_type: "merchant".into(),
            user_identity: "MASS_MERCHANT".into(),
            completion_rate: 0.99,
            positive_rate: 0.99,
            month_orders: 500,
            active_secs: 10,
            price,
            min_amount: 1_000.0,
            max_amount: 100_000.0,
            available_usdt: 50_000.0,
            pay_types: vec!["BANK".into()],
            pay_time_limit: 15,
            is_favorite: false,
            suspicious: false,
        }
    }

    fn leg(side: LegSide, offers: Vec<Offer>) -> LegView {
        LegView {
            side,
            fiat: "X".into(),
            best: offers.first().cloned(),
            passed: offers.len(),
            fetched: offers.len(),
            offers,
            total: 10,
            error: None,
            pay_methods: vec![],
        }
    }

    #[test]
    fn one_errored_leg_is_a_failure_not_a_rate_drop() {
        let mut buy = leg(LegSide::Buy, vec![offer(3.69)]);
        let mut sell = leg(LegSide::Sell, vec![offer(10.85)]);
        assert_eq!(classify_poll(&buy, &sell), PollOutcome::Ok);

        sell.error = Some("HTTP 429".into());
        assert_eq!(classify_poll(&buy, &sell), PollOutcome::Failed);

        // Even if the other leg has good data, the pair is unknown.
        buy.error = None;
        sell.error = None;
        sell.fetched = 0;
        sell.offers.clear();
        sell.best = None;
        sell.passed = 0;
        assert_eq!(classify_poll(&buy, &sell), PollOutcome::Ok);
    }

    #[test]
    fn both_legs_empty_is_a_failure() {
        let buy = LegView {
            side: LegSide::Buy,
            fiat: "AED".into(),
            best: None,
            offers: vec![],
            fetched: 0,
            passed: 0,
            total: 0,
            error: None,
            pay_methods: vec![],
        };
        let mut sell = buy.clone();
        sell.side = LegSide::Sell;
        assert_eq!(classify_poll(&buy, &sell), PollOutcome::Failed);
    }

    #[test]
    fn filtered_to_empty_is_not_a_failure() {
        // Ads came back but the user's filters rejected them: honest "no rate".
        let mut buy = leg(LegSide::Buy, vec![]);
        buy.fetched = 20;
        let mut sell = leg(LegSide::Sell, vec![]);
        sell.fetched = 20;
        assert_eq!(classify_poll(&buy, &sell), PollOutcome::Ok);
    }

    fn snapshot(settings: &Settings, buy: LegView, sell: LegView, now: i64) -> Snapshot {
        compose(settings, 1, buy, sell, None, "unavailable".into(), 0, now + 15_000, now)
    }

    #[test]
    fn stale_merge_keeps_last_good_numbers_and_timestamp() {
        let settings = Settings {
            buy_min_amount: 100.0,
            buy_max_amount: 50_000.0,
            sell_min_amount: 100.0,
            sell_max_amount: 100_000.0,
            ..Settings::default()
        };
        let good = snapshot(
            &settings,
            leg(LegSide::Buy, vec![offer(3.69)]),
            leg(LegSide::Sell, vec![offer(10.85)]),
            1_000,
        );
        assert!(good.j.is_some());

        let mut failed = snapshot(
            &settings,
            leg(LegSide::Buy, vec![]),
            leg(LegSide::Sell, vec![]),
            2_000,
        );
        merge_stale(&mut failed, Some(&good));
        assert_eq!(failed.j, good.j);
        assert_eq!(failed.ts, 1_000, "timestamp must stay with the data");
    }

    #[test]
    fn stale_merge_refuses_a_different_pair() {
        let settings = Settings::default();
        let good = snapshot(
            &settings,
            leg(LegSide::Buy, vec![offer(3.69)]),
            leg(LegSide::Sell, vec![offer(10.85)]),
            1_000,
        );
        let mut other = settings.clone();
        other.fiat_b = "USD".into();
        let mut failed = snapshot(
            &other,
            leg(LegSide::Buy, vec![]),
            leg(LegSide::Sell, vec![]),
            2_000,
        );
        merge_stale(&mut failed, Some(&good));
        assert!(failed.j.is_none(), "old pair's rate must not be reused");
    }

    fn data(buy: LegView, sell: LegView) -> PollData {
        PollData {
            fx: FxState::default(),
            buy,
            sell,
            mid: None,
            mid_source: "unavailable".into(),
            mid_age: 0,
        }
    }

    #[test]
    fn transition_fires_once_per_crossing() {
        let mut alert = AlertState::default();
        assert!(alert.transition(1_000, true, true));
        assert!(alert.active);
        assert_eq!(alert.count, 1);
        assert_eq!(alert.since, Some(1_000));

        // Still alerting: no second notification.
        assert!(!alert.transition(2_000, true, true));
        assert_eq!(alert.count, 1);

        // Rate drops: the crossing clears.
        assert!(!alert.transition(3_000, false, true));
        assert!(!alert.active);
        assert_eq!(alert.since, None);

        // Rate returns: that is a genuinely new crossing.
        assert!(alert.transition(4_000, true, true));
        assert_eq!(alert.count, 2);
    }

    #[test]
    fn thin_size_does_not_rearm_a_live_crossing() {
        let mut alert = AlertState::default();
        assert!(alert.transition(1_000, true, true));

        // Rate still above target, but the book momentarily has no tradable size.
        assert!(!alert.transition(2_000, true, false));
        assert!(alert.active, "a live alert must survive a thin book");
        assert_eq!(alert.count, 1);

        // A brand-new crossing with no size must not arm.
        let mut fresh = AlertState::default();
        assert!(!fresh.transition(1_000, true, false));
        assert!(!fresh.active);
        assert_eq!(fresh.count, 0);
    }

    #[test]
    fn failed_poll_preserves_alert_state_and_marks_stale() {
        let settings = settings();
        let mut alert = AlertState::default();
        let good = finish_poll(
            &settings,
            1,
            data(
                leg(LegSide::Buy, vec![offer(3.69)]),
                leg(LegSide::Sell, vec![offer(10.85)]),
            ),
            1_000,
            16_000,
            None,
            &mut alert,
        );
        assert!(good.fresh_alert);
        assert!(!good.snapshot.stale);

        let failed = finish_poll(
            &settings,
            1,
            data(leg(LegSide::Buy, vec![]), leg(LegSide::Sell, vec![])),
            2_000,
            17_000,
            Some(&good.snapshot),
            &mut alert,
        );
        assert!(!failed.fresh_alert);
        assert!(failed.snapshot.stale);
        assert!(failed.snapshot.alert_active, "alert must survive a failure");
        assert_eq!(failed.snapshot.alert_count, 1);
        assert_eq!(failed.snapshot.ts, 1_000, "stale data keeps its timestamp");
        assert_eq!(alert.count, 1);
    }

    #[test]
    fn pair_change_invalidates_the_previous_snapshot() {
        let mut settings = settings();
        let mut alert = AlertState::default();
        let good = finish_poll(
            &settings,
            1,
            data(
                leg(LegSide::Buy, vec![offer(3.69)]),
                leg(LegSide::Sell, vec![offer(10.85)]),
            ),
            1_000,
            16_000,
            None,
            &mut alert,
        );
        assert!(good.snapshot.j.is_some());

        // The host clears snapshot and alert state when the pair changes; a
        // subsequent failed poll must not resurrect the old pair's market.
        alert = AlertState::default();
        settings.fiat_b = "USD".into();
        let failed = finish_poll(
            &settings,
            2,
            data(leg(LegSide::Buy, vec![]), leg(LegSide::Sell, vec![])),
            2_000,
            17_000,
            None,
            &mut alert,
        );
        assert!(failed.snapshot.j.is_none());
        assert!(!failed.snapshot.alert_active);
    }
}
