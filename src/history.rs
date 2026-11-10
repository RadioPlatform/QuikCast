//! Bounded, volatile listener history: per-minute peak/starts for 24 hours and
//! per-hour approximate unique listeners. Client addresses are hashed into a
//! HyperLogLog sketch and never retained.
use std::{
    collections::VecDeque,
    hash::{BuildHasher, RandomState},
    net::IpAddr,
    sync::Mutex,
};

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;
pub(crate) const MINUTES: usize = 24 * 60;
const HOURS: usize = 24;
const PRECISION: u32 = 10;
const REGISTERS: usize = 1 << PRECISION;

#[derive(Clone)]
struct Sketch(Box<[u8; REGISTERS]>);
impl Sketch {
    fn new() -> Self {
        Self(Box::new([0; REGISTERS]))
    }
    fn insert(&mut self, hash: u64) {
        let index = (hash >> (64 - PRECISION)) as usize;
        let rank = ((hash << PRECISION).leading_zeros() + 1).min(64 - PRECISION + 1) as u8;
        if self.0[index] < rank {
            self.0[index] = rank;
        }
    }
    fn merge(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(other.0.iter()) {
            *a = (*a).max(*b);
        }
    }
    fn estimate(&self) -> u64 {
        let m = REGISTERS as f64;
        let sum: f64 = self.0.iter().map(|r| 2f64.powi(-i32::from(*r))).sum();
        let raw = 0.7213 / (1.0 + 1.079 / m) * m * m / sum;
        let zeros = self.0.iter().filter(|r| **r == 0).count();
        if raw <= 2.5 * m && zeros > 0 {
            (m * (m / zeros as f64).ln()).round() as u64
        } else {
            raw.round() as u64
        }
    }
}

struct Minute {
    start_ms: u64,
    peak: u32,
    starts: u32,
}
struct Hour {
    start_ms: u64,
    sketch: Sketch,
}
struct Inner {
    current: u32,
    /// Estimated audience with no connection to count (directory HLS); added to `current`.
    estimated: u32,
    minutes: VecDeque<Minute>,
    hours: VecDeque<Hour>,
}

pub(crate) struct History {
    inner: Mutex<Inner>,
    hasher: RandomState,
}
impl Default for History {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                current: 0,
                estimated: 0,
                minutes: VecDeque::new(),
                hours: VecDeque::new(),
            }),
            hasher: RandomState::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MinuteSample {
    pub start_ms: u64,
    pub peak: u32,
    pub starts: u32,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HourSample {
    pub start_ms: u64,
    pub unique_estimate: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub minutes: Vec<MinuteSample>,
    pub hours: Vec<HourSample>,
    pub unique_estimate_24h: u64,
    pub peak_24h: u32,
    pub starts_24h: u64,
}

impl Inner {
    /// Count a start in the current minute, raising its peak and the hour's unique sketch.
    fn record_start(&mut self, now_ms: u64, hash: Option<u64>) {
        let total = self.current.saturating_add(self.estimated);
        if let Some(minute) = self.minutes.back_mut() {
            minute.peak = minute.peak.max(total);
            minute.starts = minute.starts.saturating_add(1);
        }
        if let Some(hash) = hash {
            let hour = now_ms / HOUR_MS * HOUR_MS;
            if self.hours.back().is_none_or(|h| h.start_ms != hour) {
                self.hours.push_back(Hour {
                    start_ms: hour,
                    sketch: Sketch::new(),
                });
            }
            if let Some(hour) = self.hours.back_mut() {
                hour.sketch.insert(hash);
            }
        }
    }
    /// Advance to `now`, carrying the current audience through idle minutes.
    fn roll(&mut self, now_ms: u64) {
        let minute = now_ms / MINUTE_MS * MINUTE_MS;
        let last = self.minutes.back().map(|m| m.start_ms);
        match last {
            Some(last) if last >= minute => {}
            Some(last) => {
                let gap = ((minute - last) / MINUTE_MS) as usize;
                let first = if gap > MINUTES {
                    minute - (MINUTES as u64 - 1) * MINUTE_MS
                } else {
                    last + MINUTE_MS
                };
                let mut start = first;
                while start <= minute {
                    self.push_minute(start);
                    start += MINUTE_MS;
                }
            }
            None => self.push_minute(minute),
        }
        let cutoff = minute.saturating_sub((MINUTES as u64 - 1) * MINUTE_MS);
        while self.minutes.front().is_some_and(|m| m.start_ms < cutoff) {
            self.minutes.pop_front();
        }
        let hour_cutoff = (now_ms / HOUR_MS * HOUR_MS).saturating_sub((HOURS as u64 - 1) * HOUR_MS);
        while self.hours.front().is_some_and(|h| h.start_ms < hour_cutoff) {
            self.hours.pop_front();
        }
    }
    fn push_minute(&mut self, start_ms: u64) {
        if self.minutes.len() == MINUTES {
            self.minutes.pop_front();
        }
        self.minutes.push_back(Minute {
            start_ms,
            peak: self.current.saturating_add(self.estimated),
            starts: 0,
        });
    }
}

impl History {
    pub(crate) fn start(&self, ip: Option<IpAddr>) {
        self.start_at(crate::management::unix_ms(), ip);
    }
    pub(crate) fn end(&self) {
        self.end_at(crate::management::unix_ms());
    }
    pub(crate) fn snapshot(&self, minutes: usize) -> Snapshot {
        self.snapshot_at(crate::management::unix_ms(), minutes)
    }

    pub(crate) fn start_at(&self, now_ms: u64, ip: Option<IpAddr>) {
        let hash = ip.map(|ip| self.hasher.hash_one(crate::client::canonical_ip(ip)));
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.roll(now_ms);
        inner.current = inner.current.saturating_add(1);
        inner.record_start(now_ms, hash);
    }
    /// A new estimated (directory HLS) listener: counted as a start and in the unique
    /// estimate, while `set_estimated` supplies the audience level.
    pub(crate) fn start_estimated(&self, ip: Option<IpAddr>) {
        let now_ms = crate::management::unix_ms();
        let hash = ip.map(|ip| self.hasher.hash_one(crate::client::canonical_ip(ip)));
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.roll(now_ms);
        inner.record_start(now_ms, hash);
    }
    /// Set the current estimated audience (directory HLS sessions seen recently).
    pub(crate) fn set_estimated(&self, level: usize) {
        self.set_estimated_at(crate::management::unix_ms(), level);
    }
    pub(crate) fn set_estimated_at(&self, now_ms: u64, level: usize) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.roll(now_ms);
        inner.estimated = u32::try_from(level).unwrap_or(u32::MAX);
        let total = inner.current.saturating_add(inner.estimated);
        if let Some(minute) = inner.minutes.back_mut() {
            minute.peak = minute.peak.max(total);
        }
    }
    pub(crate) fn end_at(&self, now_ms: u64) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.roll(now_ms);
        inner.current = inner.current.saturating_sub(1);
    }
    pub(crate) fn snapshot_at(&self, now_ms: u64, minutes: usize) -> Snapshot {
        let Ok(mut inner) = self.inner.lock() else {
            return Snapshot {
                minutes: Vec::new(),
                hours: Vec::new(),
                unique_estimate_24h: 0,
                peak_24h: 0,
                starts_24h: 0,
            };
        };
        inner.roll(now_ms);
        let mut union = Sketch::new();
        for hour in &inner.hours {
            union.merge(&hour.sketch);
        }
        let peak_24h = inner.minutes.iter().map(|m| m.peak).max().unwrap_or(0);
        let starts_24h = inner.minutes.iter().map(|m| u64::from(m.starts)).sum();
        let skip = inner.minutes.len().saturating_sub(minutes.min(MINUTES));
        Snapshot {
            minutes: inner
                .minutes
                .iter()
                .skip(skip)
                .map(|m| MinuteSample {
                    start_ms: m.start_ms,
                    peak: m.peak,
                    starts: m.starts,
                })
                .collect(),
            hours: inner
                .hours
                .iter()
                .map(|h| HourSample {
                    start_ms: h.start_ms,
                    unique_estimate: h.sketch.estimate(),
                })
                .collect(),
            unique_estimate_24h: union.estimate(),
            peak_24h,
            starts_24h,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u32) -> Option<IpAddr> {
        Some(IpAddr::from(std::net::Ipv4Addr::from(0x0a00_0000 + n)))
    }

    #[test]
    fn estimated_audience_adds_to_peak_and_carries() {
        let history = History::default();
        let t0 = 10 * HOUR_MS;
        history.start_at(t0, ip(1));
        history.set_estimated_at(t0 + 1_000, 3);
        // Four listeners (one connection, three estimated) carry through idle minutes.
        let snapshot = history.snapshot_at(t0 + 2 * MINUTE_MS, 10);
        let samples: Vec<_> = snapshot.minutes.iter().map(|m| m.peak).collect();
        assert_eq!(samples, vec![4, 4, 4]);
        history.set_estimated_at(t0 + 2 * MINUTE_MS + 1_000, 0);
        let snapshot = history.snapshot_at(t0 + 3 * MINUTE_MS, 10);
        assert_eq!(snapshot.minutes.last().map(|m| m.peak), Some(1));
    }

    #[test]
    fn peak_starts_and_idle_carry() {
        let history = History::default();
        let t0 = 10 * HOUR_MS;
        history.start_at(t0, ip(1));
        history.start_at(t0 + 1_000, ip(2));
        history.end_at(t0 + 2_000);
        // One listener remains through three silent minutes.
        let snapshot = history.snapshot_at(t0 + 3 * MINUTE_MS, 10);
        let samples: Vec<_> = snapshot
            .minutes
            .iter()
            .map(|m| (m.start_ms, m.peak, m.starts))
            .collect();
        assert_eq!(
            samples,
            vec![
                (t0, 2, 2),
                (t0 + MINUTE_MS, 1, 0),
                (t0 + 2 * MINUTE_MS, 1, 0),
                (t0 + 3 * MINUTE_MS, 1, 0),
            ]
        );
        assert_eq!(snapshot.peak_24h, 2);
        assert_eq!(snapshot.starts_24h, 2);
        assert_eq!(snapshot.unique_estimate_24h, 2);
    }

    #[test]
    fn retention_is_bounded_and_old_data_expires() {
        let history = History::default();
        history.start_at(0, ip(1));
        history.end_at(1);
        let later = 3 * 24 * HOUR_MS;
        let snapshot = history.snapshot_at(later, usize::MAX);
        assert_eq!(snapshot.minutes.len(), MINUTES);
        assert_eq!(snapshot.starts_24h, 0);
        assert!(snapshot.hours.is_empty());
        assert_eq!(snapshot.unique_estimate_24h, 0);
    }

    #[test]
    fn repeat_listeners_are_not_double_counted_and_estimate_is_close() {
        let history = History::default();
        let t0 = HOUR_MS;
        for round in 0..3 {
            for n in 0..5000 {
                history.start_at(t0 + round * 10, ip(n));
                history.end_at(t0 + round * 10 + 1);
            }
        }
        let snapshot = history.snapshot_at(t0 + MINUTE_MS, 5);
        assert_eq!(snapshot.starts_24h, 15_000);
        let error = snapshot.unique_estimate_24h.abs_diff(5000) as f64 / 5000.0;
        assert!(
            error < 0.1,
            "estimate {} too far from 5000",
            snapshot.unique_estimate_24h
        );
    }

    #[test]
    fn requested_window_is_clamped() {
        let history = History::default();
        history.start_at(MINUTE_MS, None);
        assert_eq!(history.snapshot_at(MINUTE_MS, 0).minutes.len(), 0);
        assert_eq!(history.snapshot_at(MINUTE_MS, 1).minutes.len(), 1);
        assert_eq!(history.snapshot_at(MINUTE_MS, 1).minutes[0].peak, 1);
    }
}
