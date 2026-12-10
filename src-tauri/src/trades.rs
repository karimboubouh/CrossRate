//! Trade journal: what you actually received versus what CrossRate quoted.
//!
//! Quoted rates are marketplace prices; the realised rate includes everything
//! the model cannot see (an ad that moved, a partial fill, a bank fee). Logging
//! completed trades is the only way to calibrate the cost settings honestly.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Trade {
    pub ts: i64,
    pub fiat_a: String,
    pub fiat_b: String,
    /// Fiat A spent.
    pub amount_a: f64,
    /// Fiat B that landed in your account.
    pub amount_b: f64,
    /// CrossRate's quote when the trade was logged (after costs), if any.
    pub quoted_net: Option<f64>,
    pub quoted_gross: Option<f64>,
    pub mid: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TradeStats {
    pub count: usize,
    pub total_a: f64,
    pub total_b: f64,
    /// Size-weighted realised rate (fiat B per fiat A).
    pub realized_rate: Option<f64>,
    /// Size-weighted % gap between realised and quoted-after-costs
    /// (negative = you got less than quoted).
    pub slippage_pct: Option<f64>,
    /// Fiat B gained versus converting the same amounts at mid-market.
    pub gain_vs_mid_b: Option<f64>,
    pub last: Option<Trade>,
}

pub fn path(dir: &Path) -> PathBuf {
    dir.join("trades.jsonl")
}

pub fn validate(amount_a: f64, amount_b: f64) -> Result<(), String> {
    if !amount_a.is_finite() || amount_a <= 0.0 || !amount_b.is_finite() || amount_b <= 0.0 {
        return Err("Both amounts must be positive numbers".to_string());
    }
    Ok(())
}

pub fn append(dir: &Path, trade: &Trade) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path(dir))
        .map_err(|e| format!("Could not open the trade journal: {e}"))?;
    let line = serde_json::to_string(trade).map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| format!("Could not write the trade journal: {e}"))
}

pub fn load(dir: &Path) -> Vec<Trade> {
    std::fs::read_to_string(path(dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Trade>(line).ok())
        .collect()
}

/// Stats for one currency pair.
pub fn stats(trades: &[Trade], fiat_a: &str, fiat_b: &str) -> TradeStats {
    let pair: Vec<&Trade> = trades
        .iter()
        .filter(|t| t.fiat_a == fiat_a && t.fiat_b == fiat_b && t.amount_a > 0.0)
        .collect();
    let total_a: f64 = pair.iter().map(|t| t.amount_a).sum();
    let total_b: f64 = pair.iter().map(|t| t.amount_b).sum();

    let quoted: Vec<&&Trade> = pair.iter().filter(|t| t.quoted_net.is_some()).collect();
    let slippage_pct = if quoted.is_empty() {
        None
    } else {
        let a: f64 = quoted.iter().map(|t| t.amount_a).sum();
        let got: f64 = quoted.iter().map(|t| t.amount_b).sum();
        let expected: f64 = quoted
            .iter()
            .map(|t| t.amount_a * t.quoted_net.unwrap_or(0.0))
            .sum();
        (a > 0.0 && expected > 0.0).then(|| (got / expected - 1.0) * 100.0)
    };

    let with_mid: Vec<&&Trade> = pair.iter().filter(|t| t.mid.is_some()).collect();
    let gain_vs_mid_b = (!with_mid.is_empty()).then(|| {
        with_mid
            .iter()
            .map(|t| t.amount_b - t.amount_a * t.mid.unwrap_or(0.0))
            .sum()
    });

    TradeStats {
        count: pair.len(),
        total_a,
        total_b,
        realized_rate: (total_a > 0.0).then(|| total_b / total_a),
        slippage_pct,
        gain_vs_mid_b,
        last: pair.last().map(|t| (*t).clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(a: f64, b: f64, quoted: Option<f64>, mid: Option<f64>) -> Trade {
        Trade {
            ts: 1,
            fiat_a: "AED".into(),
            fiat_b: "MAD".into(),
            amount_a: a,
            amount_b: b,
            quoted_net: quoted,
            quoted_gross: quoted,
            mid,
        }
    }

    #[test]
    fn weights_by_size_and_measures_slippage() {
        let trades = vec![
            trade(10_000.0, 29_000.0, Some(2.93), Some(2.72)),
            trade(1_000.0, 2_950.0, Some(2.95), Some(2.72)),
        ];
        let s = stats(&trades, "AED", "MAD");
        assert_eq!(s.count, 2);
        assert!((s.realized_rate.unwrap() - 31_950.0 / 11_000.0).abs() < 1e-9);
        // expected 29,300 + 2,950 = 32,250; got 31,950 => -0.93%
        let slip = s.slippage_pct.unwrap();
        assert!((slip - (31_950.0 / 32_250.0 - 1.0) * 100.0).abs() < 1e-9, "{slip}");
        assert!((s.gain_vs_mid_b.unwrap() - (31_950.0 - 11_000.0 * 2.72)).abs() < 1e-6);
    }

    #[test]
    fn ignores_other_pairs_and_rejects_bad_amounts() {
        let mut other = trade(100.0, 1_000.0, None, None);
        other.fiat_b = "EGP".into();
        let s = stats(&[other], "AED", "MAD");
        assert_eq!(s.count, 0);
        assert!(s.realized_rate.is_none());
        assert!(validate(0.0, 10.0).is_err());
        assert!(validate(10.0, f64::NAN).is_err());
        assert!(validate(10.0, 29.0).is_ok());
    }

    #[test]
    fn journal_round_trips() {
        let dir = std::env::temp_dir().join(format!("crossrate-trades-{}", std::process::id()));
        let t = trade(1_000.0, 2_900.0, Some(2.91), None);
        append(&dir, &t).unwrap();
        append(&dir, &t).unwrap();
        assert_eq!(load(&dir), vec![t.clone(), t]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
