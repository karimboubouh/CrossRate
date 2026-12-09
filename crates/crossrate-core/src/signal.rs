//! The alert state machine: one notification per opportunity.
//!
//! An alert *arms* when the rate after costs clears the target, a size is
//! executable on both legs, the opportunity survives losing either ad (unless
//! the user allows fragile ones) and the rate is in the top band of recent
//! history. Once live it only *clears* when the net rate falls a margin below
//! the target (hysteresis) or drops well out of the top band, so a rate that
//! hovers around a line does not notify on every wobble. While live, a further
//! improvement by `renotify_step_pct` sends one "improved" notification, so a
//! rally that keeps climbing is not missed.

use crate::model::{Settings, Snapshot};
use serde::{Deserialize, Serialize};

/// A live alert is withdrawn (silently) when the only data behind it is older
/// than this.
pub const STALE_CLEAR_MS: i64 = 10 * 60_000;
/// Percentile points of slack before a live alert clears on the peak gate.
const PEAK_HYSTERESIS: f64 = 10.0;

/// Alert bookkeeping so we notify once per opportunity.
///
/// Persisted by the server between restarts, so a restart of the process must
/// not re-arm a crossing that was already notified.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AlertState {
    pub active: bool,
    pub since: Option<i64>,
    pub count: u32,
    /// Net rate of the last notification for this opportunity.
    pub notified_net: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertEvent {
    None,
    /// A new opportunity: notify.
    Fresh,
    /// The live opportunity got materially better: notify once more.
    Improved,
}

pub fn step(rt: &mut AlertState, snap: &Snapshot, settings: &Settings, now: i64) -> AlertEvent {
    let net = snap.j_net;

    if !rt.active {
        // `alert_active` from compose = net >= target, executable, robust.
        if snap.alert_active && snap.peak_ok {
            rt.active = true;
            rt.since = Some(now);
            rt.count = rt.count.saturating_add(1);
            rt.notified_net = net;
            return AlertEvent::Fresh;
        }
        return AlertEvent::None;
    }

    let floor = settings.threshold * (1.0 - settings.hysteresis_pct / 100.0);
    let rate_holds = net.is_some_and(|value| value >= floor);
    let peak_holds = settings.peak_percentile <= 0.0
        || snap.percentile.map_or(true, |p| {
            p >= (settings.peak_percentile - PEAK_HYSTERESIS).max(0.0)
        });
    // A momentarily thin book or a fragile reading does not clear a live
    // alert: only the rate itself does. Otherwise it would re-arm and re-notify.
    if !(rate_holds && peak_holds) {
        clear(rt);
        return AlertEvent::None;
    }

    if settings.renotify_step_pct > 0.0 && snap.feasible.ok {
        if let (Some(value), Some(last)) = (net, rt.notified_net) {
            if value >= last * (1.0 + settings.renotify_step_pct / 100.0) {
                rt.notified_net = Some(value);
                return AlertEvent::Improved;
            }
        }
    }
    AlertEvent::None
}

/// Withdraw a live alert whose data (`data_ts`) has gone stale. Returns true
/// when it did.
pub fn expire_if_stale(rt: &mut AlertState, data_ts: i64, now: i64) -> bool {
    if rt.active && now - data_ts > STALE_CLEAR_MS {
        clear(rt);
        return true;
    }
    false
}

pub fn clear(rt: &mut AlertState) {
    rt.active = false;
    rt.since = None;
    rt.notified_net = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Feasible, LegSide, LegView};

    fn leg(side: LegSide) -> LegView {
        LegView {
            side,
            fiat: "X".into(),
            best: None,
            offers: vec![],
            fetched: 1,
            passed: 0,
            total: 0,
            error: None,
            pay_methods: vec![],
        }
    }

    fn snap(net: Option<f64>, executable: bool, percentile: Option<f64>, s: &Settings) -> Snapshot {
        let mut feasible = Feasible::none("");
        feasible.ok = executable;
        let rate_met = net.is_some_and(|v| v >= s.threshold);
        Snapshot {
            ts: 0,
            rev: 1,
            fiat_a: "AED".into(),
            fiat_b: "MAD".into(),
            buy: leg(LegSide::Buy),
            sell: leg(LegSide::Sell),
            j: net,
            j_net: net,
            quote_amount: 10_000.0,
            percentile,
            peak_rate: None,
            history_hours: 0.0,
            peak_ok: s.peak_percentile <= 0.0
                || percentile.map_or(true, |p| p >= s.peak_percentile),
            j_second: None,
            fragile: false,
            threshold: s.threshold,
            mid: None,
            mid_source: String::new(),
            mid_age_secs: 0,
            spread_pct: None,
            alert_active: rate_met && executable,
            alert_since: None,
            alert_count: 0,
            feasible,
            rate_met,
            stale: false,
            error: None,
            next_poll_ms: 0,
            refresh_secs: 15,
            alert_badge: true,
            alert_sound: true,
            alert_notification: true,
            sound_name: "Glass".into(),
        }
    }

    fn settings() -> Settings {
        Settings {
            threshold: 2.75,
            hysteresis_pct: 0.2,
            peak_percentile: 0.0,
            renotify_step_pct: 0.5,
            ..Settings::default()
        }
    }

    #[test]
    fn fires_once_per_crossing() {
        let s = settings();
        let mut rt = AlertState::default();
        assert_eq!(
            step(&mut rt, &snap(Some(2.76), true, None, &s), &s, 1),
            AlertEvent::Fresh
        );
        assert_eq!(
            step(&mut rt, &snap(Some(2.761), true, None, &s), &s, 2),
            AlertEvent::None
        );
        assert_eq!(rt.count, 1);
    }

    #[test]
    fn hovering_around_target_does_not_renotify() {
        let s = settings();
        let mut rt = AlertState::default();
        step(&mut rt, &snap(Some(2.751), true, None, &s), &s, 1);
        // 2.748 is below target but inside the 0.2% band (floor 2.7445).
        for (t, v) in [(2, 2.748), (3, 2.752), (4, 2.746), (5, 2.751)] {
            assert_eq!(
                step(&mut rt, &snap(Some(v), true, None, &s), &s, t),
                AlertEvent::None
            );
        }
        assert!(rt.active);
        assert_eq!(rt.count, 1);
        // A real drop clears; the next crossing is a new alert.
        step(&mut rt, &snap(Some(2.70), true, None, &s), &s, 6);
        assert!(!rt.active);
        assert_eq!(
            step(&mut rt, &snap(Some(2.76), true, None, &s), &s, 7),
            AlertEvent::Fresh
        );
        assert_eq!(rt.count, 2);
    }

    #[test]
    fn needs_executable_size_to_arm_but_not_to_stay() {
        let s = settings();
        let mut rt = AlertState::default();
        assert_eq!(
            step(&mut rt, &snap(Some(2.80), false, None, &s), &s, 1),
            AlertEvent::None
        );
        assert_eq!(
            step(&mut rt, &snap(Some(2.80), true, None, &s), &s, 2),
            AlertEvent::Fresh
        );
        assert_eq!(
            step(&mut rt, &snap(Some(2.80), false, None, &s), &s, 3),
            AlertEvent::None
        );
        assert!(rt.active);
    }

    #[test]
    fn missing_rate_clears() {
        let s = settings();
        let mut rt = AlertState::default();
        step(&mut rt, &snap(Some(2.80), true, None, &s), &s, 1);
        step(&mut rt, &snap(None, false, None, &s), &s, 2);
        assert!(!rt.active);
    }

    #[test]
    fn notifies_again_when_the_rate_keeps_climbing() {
        let s = settings();
        let mut rt = AlertState::default();
        step(&mut rt, &snap(Some(2.80), true, None, &s), &s, 1);
        // +0.3%: not enough.
        assert_eq!(
            step(&mut rt, &snap(Some(2.8084), true, None, &s), &s, 2),
            AlertEvent::None
        );
        // +0.6% over the notified 2.80.
        assert_eq!(
            step(&mut rt, &snap(Some(2.817), true, None, &s), &s, 3),
            AlertEvent::Improved
        );
        // Measured from the last notification now.
        assert_eq!(
            step(&mut rt, &snap(Some(2.82), true, None, &s), &s, 4),
            AlertEvent::None
        );
        assert_eq!(rt.count, 1, "an improvement is the same opportunity");
    }

    #[test]
    fn peak_gate_waits_for_the_top_band() {
        let s = Settings {
            peak_percentile: 90.0,
            ..settings()
        };
        let mut rt = AlertState::default();
        // Above target but an ordinary rate for this month: wait.
        assert_eq!(
            step(&mut rt, &snap(Some(2.80), true, Some(70.0), &s), &s, 1),
            AlertEvent::None
        );
        assert_eq!(
            step(&mut rt, &snap(Some(2.84), true, Some(93.0), &s), &s, 2),
            AlertEvent::Fresh
        );
        // Slipping to the 85th percentile is within the slack...
        step(&mut rt, &snap(Some(2.83), true, Some(85.0), &s), &s, 3);
        assert!(rt.active);
        // ...the 70th is not.
        step(&mut rt, &snap(Some(2.80), true, Some(70.0), &s), &s, 4);
        assert!(!rt.active);
    }

    #[test]
    fn peak_gate_open_while_history_warms_up() {
        let s = Settings {
            peak_percentile: 90.0,
            ..settings()
        };
        let mut rt = AlertState::default();
        assert_eq!(
            step(&mut rt, &snap(Some(2.80), true, None, &s), &s, 1),
            AlertEvent::Fresh
        );
    }

    #[test]
    fn stale_data_withdraws_a_live_alert() {
        let s = settings();
        let mut rt = AlertState::default();
        step(&mut rt, &snap(Some(2.80), true, None, &s), &s, 0);
        assert!(!expire_if_stale(&mut rt, 0, STALE_CLEAR_MS - 1));
        assert!(rt.active);
        assert!(expire_if_stale(&mut rt, 0, STALE_CLEAR_MS + 1));
        assert!(!rt.active);
    }
}
