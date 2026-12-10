//! Alert copy generation, shared by desktop notifications, APNs and FCM.

use crate::model::{net_received, Feasible, Settings, Snapshot};
use crate::util::{fmt_amount_grouped, fmt_rate};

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
pub fn alert_text_for(
    snapshot: &Snapshot,
    settings: &Settings,
    improved: bool,
) -> (String, String) {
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
mod copy_tests {
    use super::*;
    use crate::engine::compose;
    use crate::model::{LegSide, LegView, Offer};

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
        let snapshot = compose(
            &settings,
            1,
            buy,
            sell,
            Some(2.726018),
            "manual".into(),
            0,
            0,
            0,
        );

        let (title, body) = alert_text(&snapshot, &settings);
        assert_eq!(title, "AED → MAD · 2.913");
        assert!(body.contains("10,000 AED buys 29,130 MAD"), "{body}");
        assert!(body.contains("Mid-market 2.726"), "{body}");
        assert!(body.contains("+1,870 MAD"), "{body}");
        assert!(body.contains("+6.9%"), "{body}");
        assert!(
            !title.contains('j') && !body.contains("R "),
            "no internal jargon: {title} / {body}"
        );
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
    use crate::engine::compose;
    use crate::model::{LegSide, LegView, Offer};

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
        let snapshot = compose(
            &settings,
            1,
            buy,
            sell,
            Some(2.726),
            "manual".into(),
            0,
            0,
            0,
        );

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
        let snapshot = compose(
            &settings,
            1,
            buy,
            sell,
            Some(2.726),
            "manual".into(),
            0,
            0,
            0,
        );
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
        let sell = leg(
            LegSide::Sell,
            "MAD",
            vec![offer(10.85, 21_700.0, 500_000.0)],
        );
        let snapshot = compose(
            &settings,
            1,
            buy,
            sell,
            Some(2.726),
            "manual".into(),
            0,
            0,
            0,
        );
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
            vec![
                offer(3.60, 1.0, 50.0),
                offer(3.70, 1_000.0, 50_000.0),
                offer(4.20, 1_000.0, 50_000.0),
            ],
        );
        let sell = leg(
            LegSide::Sell,
            "MAD",
            vec![
                offer(10.85, 1_000.0, 100_000.0),
                offer(10.80, 1_000.0, 100_000.0),
            ],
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
