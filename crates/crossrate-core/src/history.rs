//! Rolling history of executable cross rates, used to tell "the market is
//! paying more than usual" from "the market is above a fixed number".
//!
//! One sample per minute (the best executable gross rate seen in that minute)
//! is kept per currency pair and persisted next to the settings file, so the
//! percentile survives restarts.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Longest window the user can ask for.
pub const MAX_DAYS: u32 = 90;
const SAMPLE_MS: i64 = 60_000;
const DAY_MS: i64 = 86_400_000;
/// The percentile is meaningless on a few hours of data: below this much
/// coverage the peak gate stays open and the UI says the history is warming up.
pub const MIN_COVERAGE_HOURS: f64 = 24.0;
const MIN_SAMPLES: usize = 360;
/// Write to disk at most this often.
const SAVE_EVERY_MS: i64 = 10 * 60_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Sample {
    /// Start of the minute, ms since epoch.
    pub t: i64,
    /// Best executable gross rate in that minute.
    pub j: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct History {
    pub fiat_a: String,
    pub fiat_b: String,
    pub samples: VecDeque<Sample>,
    #[serde(skip)]
    pub last_saved_ms: i64,
    #[serde(skip)]
    pub dirty: bool,
}

/// Where `history` stands relative to the current rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rank {
    /// 0..100: share of samples in the window at or below the rate.
    pub percentile: f64,
    /// Rate at the requested percentile.
    pub peak_rate: f64,
    pub hours: f64,
}

impl History {
    pub fn new(fiat_a: &str, fiat_b: &str) -> Self {
        Self {
            fiat_a: fiat_a.to_string(),
            fiat_b: fiat_b.to_string(),
            ..Self::default()
        }
    }

    pub fn is_for(&self, fiat_a: &str, fiat_b: &str) -> bool {
        self.fiat_a == fiat_a && self.fiat_b == fiat_b
    }

    /// Record an executable rate. Within one minute the best rate wins, since
    /// the question the history answers is "how good does it get".
    pub fn record(&mut self, now: i64, j: f64) {
        if !j.is_finite() || j <= 0.0 {
            return;
        }
        let bucket = now - now.rem_euclid(SAMPLE_MS);
        match self.samples.back_mut() {
            Some(last) if last.t == bucket => {
                if j > last.j {
                    last.j = j;
                    self.dirty = true;
                }
            }
            Some(last) if last.t > bucket => {} // clock went backwards; ignore
            _ => {
                self.samples.push_back(Sample { t: bucket, j });
                self.dirty = true;
            }
        }
        let cutoff = now - MAX_DAYS as i64 * DAY_MS;
        while self.samples.front().is_some_and(|s| s.t < cutoff) {
            self.samples.pop_front();
        }
    }

    /// Percentile of `j` among samples from the last `days`, or `None` while
    /// there is not enough history for it to mean anything.
    pub fn rank(&self, now: i64, days: u32, j: f64, peak_percentile: f64) -> Option<Rank> {
        let cutoff = now - days as i64 * DAY_MS;
        let mut window: Vec<f64> = self
            .samples
            .iter()
            .filter(|s| s.t >= cutoff)
            .map(|s| s.j)
            .collect();
        let first = self.samples.iter().find(|s| s.t >= cutoff)?;
        let hours = (now - first.t) as f64 / 3_600_000.0;
        if window.len() < MIN_SAMPLES || hours < MIN_COVERAGE_HOURS {
            return None;
        }
        window.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let at_or_below = window.partition_point(|value| *value <= j);
        let percentile = at_or_below as f64 / window.len() as f64 * 100.0;
        let index = ((peak_percentile / 100.0) * (window.len() - 1) as f64).round() as usize;
        let peak_rate = window[index.min(window.len() - 1)];
        Some(Rank {
            percentile,
            peak_rate,
            hours,
        })
    }

    pub fn coverage_hours(&self, now: i64, days: u32) -> f64 {
        let cutoff = now - days as i64 * DAY_MS;
        self.samples
            .iter()
            .find(|s| s.t >= cutoff)
            .map(|s| (now - s.t) as f64 / 3_600_000.0)
            .unwrap_or(0.0)
    }

    pub fn should_save(&self, now: i64) -> bool {
        self.dirty && now - self.last_saved_ms >= SAVE_EVERY_MS
    }
}

pub fn path(dir: &Path, fiat_a: &str, fiat_b: &str) -> PathBuf {
    dir.join(format!("history-{fiat_a}-{fiat_b}.json"))
}

pub fn load(dir: &Path, fiat_a: &str, fiat_b: &str) -> History {
    std::fs::read(path(dir, fiat_a, fiat_b))
        .ok()
        .and_then(|raw| serde_json::from_slice::<History>(&raw).ok())
        .filter(|history| history.is_for(fiat_a, fiat_b))
        .unwrap_or_else(|| History::new(fiat_a, fiat_b))
}

pub fn save(dir: &Path, history: &mut History, now: i64) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let final_path = path(dir, &history.fiat_a, &history.fiat_b);
    let tmp_path = final_path.with_extension("json.tmp");
    let json = serde_json::to_vec(history).map_err(|e| e.to_string())?;
    std::fs::write(&tmp_path, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp_path, &final_path).map_err(|e| e.to_string())?;
    history.last_saved_ms = now;
    history.dirty = false;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_700_000_000_000;

    fn filled(hours: i64, rate_at: impl Fn(i64) -> f64) -> History {
        let mut h = History::new("AED", "MAD");
        for minute in 0..hours * 60 {
            h.record(T0 + minute * SAMPLE_MS, rate_at(minute));
        }
        h
    }

    #[test]
    fn keeps_the_best_rate_per_minute() {
        let mut h = History::new("AED", "MAD");
        h.record(T0, 2.90);
        h.record(T0 + 10_000, 2.95);
        h.record(T0 + 20_000, 2.85);
        h.record(T0 + SAMPLE_MS, 2.80);
        assert_eq!(h.samples.len(), 2);
        assert_eq!(h.samples[0].j, 2.95);
    }

    #[test]
    fn no_rank_until_a_day_of_history() {
        let h = filled(6, |_| 2.9);
        assert!(h.rank(T0 + 6 * 3_600_000, 30, 3.0, 90.0).is_none());
    }

    #[test]
    fn ranks_against_the_window() {
        // 48 h of rates cycling 2.80..2.99.
        let h = filled(48, |m| 2.80 + (m % 20) as f64 * 0.01);
        let now = T0 + 48 * 3_600_000;
        let top = h.rank(now, 30, 2.99, 90.0).unwrap();
        assert!((top.percentile - 100.0).abs() < 1e-9);
        let low = h.rank(now, 30, 2.80, 90.0).unwrap();
        assert!(low.percentile <= 5.0 + 1e-9, "{}", low.percentile);
        // The 90th percentile of 2.80..2.99 lands at 2.97 or 2.98.
        assert!(
            top.peak_rate >= 2.97 - 1e-9 && top.peak_rate <= 2.98 + 1e-9,
            "{}",
            top.peak_rate
        );
    }

    #[test]
    fn drops_samples_past_the_maximum_window() {
        let mut h = History::new("AED", "MAD");
        h.record(T0, 2.9);
        h.record(T0 + (MAX_DAYS as i64 + 1) * DAY_MS, 2.9);
        assert_eq!(h.samples.len(), 1);
    }

    #[test]
    fn round_trips_through_disk_per_pair() {
        let dir = std::env::temp_dir().join(format!("crossrate-hist-{}", std::process::id()));
        let mut h = filled(1, |_| 2.9);
        save(&dir, &mut h, T0).unwrap();
        assert!(!h.dirty);
        let back = load(&dir, "AED", "MAD");
        assert_eq!(back.samples.len(), 60);
        assert!(load(&dir, "AED", "EGP").samples.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
