//! The polling engine: fetch both legs, filter, compute the cross rate, drive
//! alerts, the tray badge and the UI.

use crate::alerts;
use crate::binance::{self, Query};
use crate::filters;
use crate::fx;
use crate::history::{self, History};
use crate::model::*;
use crate::signal::{self, AlertEvent};
use crate::state::AppState;
use crate::tray;
use crate::util::{fmt_amount_compact, fmt_amount_grouped, fmt_rate, now_ms};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

pub const SNAPSHOT_EVENT: &str = "crossrate://snapshot";
/// Offers kept per leg for pair matching (the UI renders the best few).
const MAX_CANDIDATES: usize = 40;

pub async fn run(app: AppHandle) {
    // Give the webview a moment to attach its event listeners.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut consecutive_failures: u32 = 0;
    // One-off diagnostics: where the status item actually sits.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    if let Some(rect) = tray::rect(&app) {
        crate::util::log_line(&format!(
            "status item rect: pos={:?} size={:?}",
            rect.position, rect.size
        ));
    } else {
        crate::util::log_line("status item rect unavailable");
    }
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
        let (fx_after, mid, mid_source, mid_age) = fx::resolve(
            &state.http,
            &fx_before,
            &settings.fiat_a,
            &settings.fiat_b,
            settings.mid_override,
        )
        .await;
        *state.fx.write().await = fx_after;

        let (buy_view, sell_view) = tokio::join!(
            fetch_leg(&state.http, &settings, LegSide::Buy),
            fetch_leg(&state.http, &settings, LegSide::Sell)
        );
        // Headline rate comes from the best pair that is actually tradable.
        let (buy_view, sell_view) = resolve_pair(buy_view, sell_view, &settings);

        // If the user saved settings while this poll was in flight, the numbers
        // belong to the previous configuration: drop them and poll again.
        if state
            .settings_rev
            .load(std::sync::atomic::Ordering::Relaxed)
            != rev
        {
            crate::util::log_line("settings changed during poll; discarding result");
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

        let poll_failed = classify_poll(&buy_view, &sell_view) == PollOutcome::Failed;

        let mut snapshot = compose(
            &settings,
            rev,
            buy_view,
            sell_view,
            mid,
            mid_source,
            mid_age,
            next_poll_ms,
            now,
        );

        if poll_failed {
            consecutive_failures = consecutive_failures.saturating_add(1);
            snapshot.stale = true;

            // Keep the last good market, but only for the same pair and with its
            // original timestamp so "updated Xs ago" stays truthful.
            let previous = state.snapshot.read().await.clone();
            merge_stale(&mut snapshot, previous.as_ref());

            // Unknown data neither arms nor clears an alert — until it is too
            // old to stand behind, then the alert is withdrawn silently.
            let mut alert = state.alert.lock().await;
            if signal::expire_if_stale(&mut alert, snapshot.ts, now) {
                crate::util::log_line("alert withdrawn: market data too old");
            }
            snapshot.alert_active = alert.active;
            snapshot.alert_since = alert.since;
            snapshot.alert_count = alert.count;
        } else {
            consecutive_failures = 0;

            // History: record the executable rate, then rank the current one.
            {
                let mut hist = state.history.lock().await;
                if !hist.is_for(&settings.fiat_a, &settings.fiat_b) {
                    if hist.dirty {
                        let _ = history::save(&data_dir, &mut hist, now);
                    }
                    *hist = history::load(&data_dir, &settings.fiat_a, &settings.fiat_b);
                }
                if snapshot.feasible.ok {
                    if let Some(j) = snapshot.j {
                        hist.record(now, j);
                    }
                }
                apply_rank(&mut snapshot, &hist, &settings, now);
                if hist.should_save(now) {
                    if let Err(error) = history::save(&data_dir, &mut hist, now) {
                        crate::util::log_line(&format!("history save failed: {error}"));
                    }
                }
            }

            let (event, active, since, count) = {
                let mut alert = state.alert.lock().await;
                let event = signal::step(&mut alert, &snapshot, &settings, now);
                (event, alert.active, alert.since, alert.count)
            };

            if event != AlertEvent::None {
                let (title, body) =
                    alert_text_for(&snapshot, &settings, event == AlertEvent::Improved);
                crate::util::log_line(&format!("ALERT \"{title}\" | \"{body}\""));
                if settings.alert_notification {
                    alerts::notify(&app, &title, &body);
                }
                if settings.alert_sound {
                    alerts::play_sound(&settings.sound_name);
                }
            }

            snapshot.alert_active = active;
            snapshot.alert_since = since;
            snapshot.alert_count = count;
        }

        *state.snapshot.write().await = Some(snapshot.clone());
        let _ = app.emit(SNAPSHOT_EVENT, &snapshot);
        tray::update(&app, &snapshot);

        crate::util::log_line(&format!(
            "{}→{} j={} net={} R={} pct={} buy={}({}/{}) sell={}({}/{}) alert={}{}{}{}{}",
            snapshot.fiat_a,
            snapshot.fiat_b,
            snapshot.j.map(fmt_rate).unwrap_or_else(|| "-".into()),
            snapshot.j_net.map(fmt_rate).unwrap_or_else(|| "-".into()),
            fmt_rate(snapshot.threshold),
            snapshot
                .percentile
                .map(|p| format!("{p:.0}"))
                .unwrap_or_else(|| "-".into()),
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
        ));

        let elapsed_ms = started.elapsed().as_millis() as u64;
        let sleep_ms = interval_ms.saturating_sub(elapsed_ms).max(1_200);

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
            _ = &mut wake => {
                crate::util::log_line("woken early by settings change or manual refresh");
            }
        }
    }
}

async fn fetch_leg(client: &reqwest::Client, settings: &Settings, side: LegSide) -> LegView {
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
                // Page on while nothing usable came back. Bait ads are shown
                // but never used, so a page of only bait counts as empty.
                let usable = kept.iter().any(|offer| !offer.suspicious);
                let want_more = !usable && total > (page * PAGE_ROWS) as i64 && page < 3;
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

    // Bait ads (priced far from the book median) are never shown or used.
    collected.retain(|offer| !offer.suspicious);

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

/// Best executable pair: highest cross rate among buy/sell ads whose limits
/// overlap. Ads flagged as bait (price far from the book median) are never
/// used, and `skip_buy` / `skip_sell` remove one ad by id (for fragility).
fn best_pair(
    buy: &[Offer],
    sell: &[Offer],
    settings: &Settings,
    skip_buy: Option<&str>,
    skip_sell: Option<&str>,
) -> Option<(usize, usize, f64)> {
    let mut best: Option<(usize, usize, f64)> = None;
    for (bi, buy_offer) in buy.iter().enumerate() {
        if buy_offer.price <= 0.0
            || buy_offer.suspicious
            || skip_buy.is_some_and(|id| id == buy_offer.adv_no)
        {
            continue;
        }
        for (si, sell_offer) in sell.iter().enumerate() {
            if sell_offer.price <= 0.0
                || sell_offer.suspicious
                || skip_sell.is_some_and(|id| id == sell_offer.adv_no)
            {
                continue;
            }
            let j = sell_offer.price / buy_offer.price;
            if best.is_some_and(|(_, _, current)| j <= current) {
                continue;
            }
            if !filters::feasibility(buy_offer, sell_offer, settings).ok {
                continue;
            }
            best = Some((bi, si, j));
        }
    }
    best
}

/// The cheapest buy ad and the most expensive sell ad are not necessarily
/// tradable at the same size. Pick the pair with the best cross rate whose
/// advertised limits actually overlap, so the headline rate is actionable.
fn resolve_pair(mut buy: LegView, mut sell: LegView, settings: &Settings) -> (LegView, LegView) {
    if let Some((bi, si, _)) = best_pair(&buy.offers, &sell.offers, settings, None, None) {
        if let Some(offer) = buy.offers.get(bi).cloned() {
            buy.best = Some(offer);
        }
        if let Some(offer) = sell.offers.get(si).cloned() {
            sell.best = Some(offer);
        }
    } else {
        // Nothing pairs up: show the best non-bait ad on each side so the UI
        // can explain the size mismatch.
        buy.best = buy.offers.iter().find(|offer| !offer.suspicious).cloned();
        sell.best = sell.offers.iter().find(|offer| !offer.suspicious).cloned();
    }

    (buy, sell)
}

/// Whether a poll produced usable numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PollOutcome {
    Ok,
    /// Unknown data: an error, or nothing came back at all.
    Failed,
}

/// A leg that errored — or a completely empty response — means "unknown", not
/// "rate below target". Filters rejecting every advertisement is NOT a failure:
/// that is a valid market state and must clear the headline rate honestly.
pub(crate) fn classify_poll(buy: &LegView, sell: &LegView) -> PollOutcome {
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
pub(crate) fn merge_stale(snapshot: &mut Snapshot, previous: Option<&Snapshot>) {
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
    snapshot.j_net = previous.j_net;
    snapshot.quote_amount = previous.quote_amount;
    snapshot.j_second = previous.j_second;
    snapshot.fragile = previous.fragile;
    snapshot.feasible = previous.feasible.clone();
    snapshot.rate_met = previous.rate_met;
    snapshot.spread_pct = previous.spread_pct;
    snapshot.percentile = previous.percentile;
    snapshot.peak_rate = previous.peak_rate;
    snapshot.history_hours = previous.history_hours;
    snapshot.peak_ok = previous.peak_ok;
    snapshot.ts = previous.ts;
}

/// Rank the current rate against recent history and decide whether the peak
/// gate is open. While history is too short to judge, the gate stays open and
/// the target alone decides.
pub(crate) fn apply_rank(snapshot: &mut Snapshot, hist: &History, settings: &Settings, now: i64) {
    snapshot.history_hours = hist.coverage_hours(now, settings.history_days);
    let pct = if settings.peak_percentile > 0.0 {
        settings.peak_percentile
    } else {
        90.0
    };
    let rank = snapshot
        .j
        .and_then(|j| hist.rank(now, settings.history_days, j, pct));
    snapshot.percentile = rank.map(|r| r.percentile);
    snapshot.peak_rate = rank.map(|r| r.peak_rate);
    snapshot.peak_ok = settings.peak_percentile <= 0.0
        || rank.map_or(true, |r| r.percentile >= settings.peak_percentile);
}

#[allow(clippy::too_many_arguments)]
fn compose(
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

    let mut quote_amount = settings.notify_amount.max(1.0);
    let (j, j_net, feasible, rate_met, alert_active, fragile, j_second) =
        match (best_buy.as_ref(), best_sell.as_ref()) {
            (Some(buy_offer), Some(sell_offer)) => {
                let j = sell_offer.price / buy_offer.price;
                let feasible = filters::feasibility(buy_offer, sell_offer, settings);
                quote_amount = quoted_amount_for(settings, &feasible).0;
                let j_net = net_rate(settings, j, quote_amount);
                let rate_met = j_net >= settings.threshold;
                let (j_second, fragile) = if rate_met && feasible.ok {
                    runner_up(&buy, &sell, settings, quote_amount)
                } else {
                    (None, false)
                };
                let robust_ok = !settings.require_robust || !fragile;
                let alert_active = rate_met && feasible.ok && robust_ok;
                (
                    Some(j),
                    Some(j_net),
                    feasible,
                    rate_met,
                    alert_active,
                    fragile,
                    j_second,
                )
            }
            _ => (
                None,
                None,
                Feasible::none("Waiting for matching offers on both legs"),
                false,
                false,
                false,
                None,
            ),
        };

    // Edge over mid-market, measured on what actually lands after costs.
    let spread_pct = match (j_net, mid) {
        (Some(net), Some(mid)) if mid > 0.0 => Some((net / mid - 1.0) * 100.0),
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
        j_net,
        quote_amount,
        percentile: None,
        peak_rate: None,
        history_hours: 0.0,
        peak_ok: true,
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

/// What the opportunity is worth if either chosen ad disappears: the best
/// remaining executable pair without the buy ad, and without the sell ad.
/// Returns the worse of the two, and whether that falls below the target.
/// With no executable alternative at all the opportunity rests on one ad, so
/// it is fragile by definition.
fn runner_up(
    buy: &LegView,
    sell: &LegView,
    settings: &Settings,
    amount_a: f64,
) -> (Option<f64>, bool) {
    let (Some(buy_top), Some(sell_top)) = (buy.best.as_ref(), sell.best.as_ref()) else {
        return (None, false);
    };
    let without_buy = best_pair(&buy.offers, &sell.offers, settings, Some(&buy_top.adv_no), None)
        .map(|(_, _, j)| j);
    let without_sell =
        best_pair(&buy.offers, &sell.offers, settings, None, Some(&sell_top.adv_no))
            .map(|(_, _, j)| j);

    let worst_case = match (without_buy, without_sell) {
        (Some(a), Some(b)) => Some(a.min(b)),
        _ => None,
    };
    let fragile = worst_case.map_or(true, |alt| {
        net_rate(settings, alt, amount_a) < settings.threshold
    });
    (worst_case, fragile)
}

/// How the quoted size relates to what the user configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeQuote {
    /// The configured amount is tradable as-is.
    Exact,
    /// Capped by the largest size the books allow ("Up to …").
    Capped,
    /// Raised to the smallest tradable ticket ("Minimum …").
    Floored,
}

/// The size to quote: the user's configured amount, clamped into the window
/// that is actually tradable right now.
pub fn quoted_amount_for(settings: &Settings, feasible: &Feasible) -> (f64, SizeQuote) {
    let want = settings.notify_amount.max(1.0);
    if feasible.ok {
        let (low, high) = (feasible.a_min, feasible.a_max);
        if high >= low && high > 0.0 {
            if want > high {
                return (high, SizeQuote::Capped);
            }
            if want < low {
                return (low, SizeQuote::Floored);
            }
        }
    }
    (want, SizeQuote::Exact)
}

pub fn quoted_amount(settings: &Settings, snapshot: &Snapshot) -> (f64, SizeQuote) {
    quoted_amount_for(settings, &snapshot.feasible)
}

fn quote_prefix(quote: SizeQuote) -> &'static str {
    match quote {
        SizeQuote::Exact => "",
        SizeQuote::Capped => "Up to ",
        SizeQuote::Floored => "Minimum ",
    }
}

/// Alert copy for a fresh alert.
pub fn alert_text(snapshot: &Snapshot, settings: &Settings) -> (String, String) {
    alert_text_for(snapshot, settings, false)
}

/// Alert copy. Leads with the rate you actually get (after costs), then the
/// money at the configured size, how unusual the rate is, and the edge over
/// mid-market. Deliberately avoids internal vocabulary: no "j", no "R".
pub fn alert_text_for(snapshot: &Snapshot, settings: &Settings, improved: bool) -> (String, String) {
    let a = &settings.fiat_a;
    let b = &settings.fiat_b;
    let gross = snapshot.j.unwrap_or(0.0);
    let (amount, quote) = quoted_amount(settings, snapshot);
    let has_costs = settings.cost_pct > 0.0 || settings.fixed_cost_b > 0.0;
    let received = if gross > 0.0 {
        net_received(settings, gross, amount)
    } else {
        0.0
    };
    let rate = if amount > 0.0 { received / amount } else { 0.0 };

    let title = if improved {
        format!("{a} → {b} · {} — improved", fmt_rate(rate))
    } else {
        format!("{a} → {b} · {}", fmt_rate(rate))
    };

    let mut body = format!(
        "{}{} {} buys {} {}{}",
        quote_prefix(quote),
        fmt_amount_grouped(amount),
        a,
        fmt_amount_grouped(received),
        b,
        if has_costs { " after costs" } else { "" },
    );
    match snapshot.mid {
        Some(mid) if mid > 0.0 => {
            let gain = received - amount * mid;
            let pct = (rate / mid - 1.0) * 100.0;
            body.push_str(&format!(
                ". Mid-market {} — {} {} ({:+.1}%) {}.",
                fmt_rate(mid),
                signed_amount(gain),
                b,
                pct,
                if gain >= 0.0 { "better" } else { "worse" }
            ));
        }
        _ => body.push_str(&format!(" at {} {} per {}.", fmt_rate(rate), b, a)),
    }

    if let Some(pct) = snapshot.percentile {
        let top = (100.0 - pct).max(1.0);
        body.push_str(&format!(
            " Top {:.0}% of the last {} days.",
            top, settings.history_days
        ));
    }

    if snapshot.fragile {
        body.push_str(" Rests on a single ad.");
    }

    (title, body)
}

fn signed_amount(value: f64) -> String {
    if value >= 0.0 {
        format!("+{}", fmt_amount_grouped(value))
    } else {
        fmt_amount_grouped(value)
    }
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
        // A second ad on each side keeps the opportunity above target if
        // either top ad disappears, so it is not fragile.
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69), offer("b2", 3.70)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85), offer("s2", 10.84)]);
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
    fn single_ad_per_leg_is_fragile() {
        // One ad per leg: if either disappears there is nothing left, so the
        // opportunity rests on a single ad.
        let s = settings();
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]);
        let snap = compose(&s, 1, buy.clone(), sell.clone(), None, "unavailable".into(), 0, 0, 0);
        assert!(snap.rate_met && snap.feasible.ok);
        assert!(snap.j_second.is_none());
        assert!(snap.fragile);
        assert!(!snap.alert_active, "robust opportunities are required by default");

        let lenient = Settings {
            require_robust: false,
            ..settings()
        };
        let snap = compose(&lenient, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        assert!(snap.alert_active);
    }

    #[test]
    fn fragile_when_losing_either_ad_breaks_the_target() {
        // Losing the buy ad still leaves 10.85/3.70 = 2.932, but losing the sell
        // ad leaves only 9.80/3.69 = 2.656: one bad side is enough.
        let s = settings();
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69), offer("b2", 3.70)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85), offer("s2", 9.80)]);
        let snap = compose(&s, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        assert!(snap.fragile);
        assert!((snap.j_second.unwrap() - 9.80 / 3.69).abs() < 1e-9);
    }

    #[test]
    fn costs_are_taken_before_the_target() {
        // Gross 10.85/3.69 = 2.940; 7% all-in costs leave 2.735 < 2.75.
        let s = Settings {
            cost_pct: 7.0,
            require_robust: false,
            ..settings()
        };
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]);
        let snap = compose(&s, 1, buy, sell, Some(2.70), "manual".into(), 0, 0, 0);
        let net = snap.j_net.unwrap();
        assert!((net - 2.940379 * 0.93).abs() < 1e-5, "net={net}");
        assert!(!snap.rate_met);
        assert!(!snap.alert_active);
        // The edge over mid-market is measured after costs too.
        assert!((snap.spread_pct.unwrap() - (net / 2.70 - 1.0) * 100.0).abs() < 1e-9);
    }

    #[test]
    fn fixed_cost_is_spread_over_the_quoted_size() {
        let s = Settings {
            fixed_cost_b: 100.0,
            notify_amount: 1_000.0,
            require_robust: false,
            ..settings()
        };
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]);
        let snap = compose(&s, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        // 1,000 AED -> 2,940.38 MAD - 100 MAD fee = 2.840 per AED.
        assert!((snap.j_net.unwrap() - 2.840379).abs() < 1e-5);
    }

    #[test]
    fn bait_ads_never_drive_the_headline() {
        let s = Settings {
            require_robust: false,
            ..settings()
        };
        let mut bait = offer("bait", 3.40);
        bait.suspicious = true;
        let (buy, _sell) = resolve_pair(
            leg(LegSide::Buy, "AED", vec![bait, offer("real", 3.69)]),
            leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]),
            &s,
        );
        assert_eq!(buy.best.as_ref().unwrap().nickname, "real");
        assert_eq!(buy.offers.len(), 2, "bait stays visible in the list");
    }

    #[test]
    fn peak_gate_uses_history() {
        use crate::history::History;
        let s = Settings {
            require_robust: false,
            peak_percentile: 90.0,
            ..settings()
        };
        let mut hist = History::new("AED", "MAD");
        // Two days of 2.90..2.99.
        let t0 = 1_700_000_000_000i64;
        for minute in 0..2 * 24 * 60 {
            hist.record(t0 + minute * 60_000, 2.90 + (minute % 10) as f64 * 0.01);
        }
        let now = t0 + 2 * 86_400_000;
        let buy = leg(LegSide::Buy, "AED", vec![offer("b1", 3.69)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer("s1", 10.85)]);
        // 2.940 clears the target but sits mid-pack.
        let mut snap = compose(&s, 1, buy, sell, None, "unavailable".into(), 0, 0, now);
        apply_rank(&mut snap, &hist, &s, now);
        assert!(snap.alert_active);
        assert!(!snap.peak_ok, "percentile {:?}", snap.percentile);
        assert!(snap.peak_rate.unwrap() >= 2.98);
        assert!(snap.history_hours >= 47.0);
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
mod alert_copy_tests {
    use super::*;

    fn offer(price: f64) -> Offer {
        Offer {
            adv_no: "a".into(),
            user_no: "u".into(),
            nickname: "MBebars".into(),
            user_type: "merchant".into(),
            user_identity: "MASS_MERCHANT".into(),
            completion_rate: 0.96,
            positive_rate: 0.98,
            month_orders: 1007,
            active_secs: 30,
            price,
            min_amount: 1_000.0,
            max_amount: 100_000.0,
            available_usdt: 50_000.0,
            pay_types: vec!["cihmorocco".into()],
            pay_time_limit: 15,
            is_favorite: false,
            suspicious: false,
        }
    }

    fn leg(side: LegSide, fiat: &str, offers: Vec<Offer>) -> LegView {
        LegView {
            side,
            fiat: fiat.into(),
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
    fn copy_leads_with_rate_and_uses_configured_amount() {
        let settings = Settings {
            fiat_a: "AED".into(),
            fiat_b: "MAD".into(),
            threshold: 2.75,
            notify_amount: 10_000.0,
            buy_min_amount: 100.0,
            buy_max_amount: 50_000.0,
            sell_min_amount: 100.0,
            sell_max_amount: 100_000.0,
            ..Settings::default()
        };
        // 10.752 / 3.691 = 2.9130 MAD per AED
        let buy = leg(LegSide::Buy, "AED", vec![offer(3.691)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer(10.752)]);
        let snapshot = compose(&settings, 1, buy, sell, Some(2.726018), "manual".into(), 0, 0, 0);

        let (title, body) = alert_text(&snapshot, &settings);
        assert_eq!(title, "AED → MAD · 2.913");
        assert!(body.contains("10,000 AED buys 29,130 MAD"), "{body}");
        assert!(body.contains("Mid-market 2.726"), "{body}");
        assert!(body.contains("+1,870 MAD"), "{body}");
        assert!(body.contains("+6.9%"), "{body}");
        assert!(!title.contains('j') && !body.contains("R "), "no internal jargon: {title} / {body}");
    }

    #[test]
    fn copy_works_without_a_mid_rate() {
        let settings = Settings {
            fiat_a: "AED".into(),
            fiat_b: "MAD".into(),
            notify_amount: 1_000.0,
            buy_min_amount: 100.0,
            buy_max_amount: 50_000.0,
            sell_min_amount: 100.0,
            sell_max_amount: 100_000.0,
            ..Settings::default()
        };
        let buy = leg(LegSide::Buy, "AED", vec![offer(3.691)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer(10.752)]);
        let snapshot = compose(&settings, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        let (title, body) = alert_text(&snapshot, &settings);
        assert_eq!(title, "AED → MAD · 2.913");
        assert!(body.contains("1,000 AED buys 2,913 MAD"), "{body}");
        assert!(!body.contains("Mid-market"), "{body}");
    }
}

#[cfg(test)]
mod quoting_tests {
    use super::*;

    fn offer(price: f64, min: f64, max: f64) -> Offer {
        Offer {
            adv_no: format!("adv-{price}"),
            user_no: "u".into(),
            nickname: "MBebars".into(),
            user_type: "merchant".into(),
            user_identity: "MASS_MERCHANT".into(),
            completion_rate: 0.96,
            positive_rate: 0.98,
            month_orders: 1000,
            active_secs: 30,
            price,
            min_amount: min,
            max_amount: max,
            available_usdt: 50_000.0,
            pay_types: vec!["BANK".into()],
            pay_time_limit: 15,
            is_favorite: false,
            suspicious: false,
        }
    }

    fn leg(side: LegSide, fiat: &str, offers: Vec<Offer>) -> LegView {
        LegView {
            side,
            fiat: fiat.into(),
            best: offers.first().cloned(),
            passed: offers.len(),
            fetched: offers.len(),
            offers,
            total: 10,
            error: None,
            pay_methods: vec![],
        }
    }

    fn base_settings(notify_amount: f64) -> Settings {
        Settings {
            fiat_a: "AED".into(),
            fiat_b: "MAD".into(),
            threshold: 2.5,
            notify_amount,
            buy_min_amount: 100.0,
            buy_max_amount: 50_000.0,
            sell_min_amount: 100.0,
            sell_max_amount: 100_000.0,
            ..Settings::default()
        }
    }

    #[test]
    fn quotes_configured_size_when_it_is_tradable() {
        let settings = base_settings(5_000.0);
        let buy = leg(LegSide::Buy, "AED", vec![offer(3.69, 1_000.0, 50_000.0)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer(10.85, 1_000.0, 100_000.0)]);
        let snapshot = compose(&settings, 1, buy, sell, Some(2.726), "manual".into(), 0, 0, 0);

        let (amount, quote) = quoted_amount(&settings, &snapshot);
        assert_eq!(quote, SizeQuote::Exact);
        assert!((amount - 5_000.0).abs() < 0.01);
    }

    #[test]
    fn never_quotes_more_than_is_tradable() {
        // Ask for 100,000 AED but the sell ad caps out around 9,200 USDT.
        let settings = base_settings(100_000.0);
        let buy = leg(LegSide::Buy, "AED", vec![offer(3.69, 1_000.0, 50_000.0)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer(10.85, 1_000.0, 100_000.0)]);
        let snapshot = compose(&settings, 1, buy, sell, Some(2.726), "manual".into(), 0, 0, 0);
        assert!(snapshot.feasible.ok, "{}", snapshot.feasible.reason);

        let (amount, quote) = quoted_amount(&settings, &snapshot);
        assert_eq!(quote, SizeQuote::Capped);
        assert!(amount <= snapshot.feasible.a_max + 0.01);
        assert!(amount >= snapshot.feasible.a_min - 0.01);

        let (_, body) = alert_text(&snapshot, &settings);
        assert!(body.starts_with("Up to "), "{body}");
    }

    #[test]
    fn floors_to_the_smallest_tradable_ticket() {
        // Ask for 100 AED, but the sell ad will not take less than ~2,000 AED.
        let settings = base_settings(100.0);
        let buy = leg(LegSide::Buy, "AED", vec![offer(3.69, 100.0, 500_000.0)]);
        let sell = leg(LegSide::Sell, "MAD", vec![offer(10.85, 21_700.0, 500_000.0)]);
        let snapshot = compose(&settings, 1, buy, sell, Some(2.726), "manual".into(), 0, 0, 0);
        assert!(snapshot.feasible.ok, "{}", snapshot.feasible.reason);

        let (amount, quote) = quoted_amount(&settings, &snapshot);
        assert_eq!(quote, SizeQuote::Floored);
        assert!(amount > 100.0);
        let (_, body) = alert_text(&snapshot, &settings);
        assert!(body.starts_with("Minimum "), "{body}");
    }

    #[test]
    fn fragile_uses_the_chosen_pair_members() {
        // The engine picked the second buy ad; its next alternative must be the
        // third, not the (better) first ad that was rejected on size.
        let settings = base_settings(10_000.0);
        let buy = leg(
            LegSide::Buy,
            "AED",
            vec![offer(3.60, 1.0, 50.0), offer(3.70, 1_000.0, 50_000.0), offer(4.20, 1_000.0, 50_000.0)],
        );
        let sell = leg(
            LegSide::Sell,
            "MAD",
            vec![offer(10.85, 1_000.0, 100_000.0), offer(10.80, 1_000.0, 100_000.0)],
        );
        let (mut buy, mut sell) = (buy, sell);
        buy.best = buy.offers.get(1).cloned();
        sell.best = sell.offers.first().cloned();

        let snapshot = compose(&settings, 1, buy, sell, None, "unavailable".into(), 0, 0, 0);
        // Without the chosen buy ad, the 3.60 ad still cannot trade the size, so
        // the fallback is 10.85/4.20 = 2.583 (worse than losing the sell ad:
        // 10.80/3.70 = 2.919).
        let alternative = snapshot.j_second.expect("runner-up expected");
        assert!((alternative - 2.583).abs() < 0.01, "alt={alternative}");
    }
}

#[cfg(test)]
mod poll_tests {
    use super::*;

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
}

/// Live end-to-end check against Binance P2P and the FX API, with the default
/// settings: run with `cargo test --lib live_pipeline -- --ignored --nocapture`
/// from a network that can reach Binance (it is blocked in some regions).
#[cfg(test)]
mod live_pipeline {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn live_pipeline_default_settings() {
        let http = reqwest::Client::builder()
            .user_agent(crate::state::USER_AGENT)
            .build()
            .unwrap();
        let settings = Settings::default();
        let (buy, sell) = tokio::join!(
            fetch_leg(&http, &settings, LegSide::Buy),
            fetch_leg(&http, &settings, LegSide::Sell)
        );
        assert!(buy.error.is_none(), "buy leg: {:?}", buy.error);
        assert!(sell.error.is_none(), "sell leg: {:?}", sell.error);
        assert!(buy.offers.iter().all(|o| !o.suspicious), "bait ad in buy list");
        assert!(sell.offers.iter().all(|o| !o.suspicious), "bait ad in sell list");
        // Buy leg: cheapest AED per USDT first. Sell leg: most MAD per USDT first.
        assert!(buy.offers.windows(2).all(|w| w[0].price <= w[1].price));
        assert!(sell.offers.windows(2).all(|w| w[0].price >= w[1].price));

        let (buy, sell) = resolve_pair(buy, sell, &settings);
        let mid = fx::fetch_mid(&http, &settings.fiat_a, &settings.fiat_b).await.ok();
        let snap = compose(&settings, 1, buy, sell, mid, "live".into(), 0, 0, now_ms());

        let show = |o: &Option<Offer>| {
            o.as_ref()
                .map(|o| {
                    format!(
                        "{} @ {:.3} ({:.0}% / {} orders, {}–{} fiat, {:.0} USDT left)",
                        o.nickname,
                        o.price,
                        o.completion_rate * 100.0,
                        o.month_orders,
                        o.min_amount,
                        o.max_amount,
                        o.available_usdt
                    )
                })
                .unwrap_or_else(|| "-".into())
        };
        println!("buy  {}: {} passed of {} fetched", snap.buy.fiat, snap.buy.passed, snap.buy.fetched);
        println!("     best {}", show(&snap.buy.best));
        println!("sell {}: {} passed of {} fetched", snap.sell.fiat, snap.sell.passed, snap.sell.fetched);
        println!("     best {}", show(&snap.sell.best));
        println!(
            "rate {:?} MAD/AED · mid {:?} · vs mid {:?}% · executable {} ({:.0}–{:.0} AED){} · fragile {} · worst-case {:?}",
            snap.j.map(|j| (j * 10_000.0).round() / 10_000.0),
            mid,
            snap.spread_pct.map(|p| (p * 100.0).round() / 100.0),
            snap.feasible.ok,
            snap.feasible.a_min,
            snap.feasible.a_max,
            if snap.feasible.ok { String::new() } else { format!(" [{}]", snap.feasible.reason) },
            snap.fragile,
            snap.j_second,
        );

        let j = snap.j.expect("no rate from the live book");
        assert!(j > 2.0 && j < 4.0, "AED->MAD cross rate looks wrong: {j}");
        if let Some(mid) = mid {
            assert!((j / mid - 1.0).abs() < 0.30, "rate {j} too far from mid {mid}");
        }
    }
}
