//! Fixed counters and UTC presentation; statistics never synchronize media ownership.
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn add(counter: &AtomicU64, amount: u64) {
    let _ = counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
        Some(old.saturating_add(amount))
    });
}

pub(crate) fn timestamp(ms: u64) -> String {
    let seconds = ms / 1000;
    let days = (seconds / 86400) as i64;
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60,
        ms % 1000
    )
}

#[derive(Default)]
pub(crate) struct Disconnects([AtomicU64; 11]);
impl Disconnects {
    pub(crate) fn record(&self, reason: crate::error::DisconnectReason) {
        add(&self.0[reason as usize], 1);
    }
    pub(crate) fn snapshot(&self) -> std::collections::BTreeMap<&'static str, u64> {
        crate::error::DisconnectReason::ALL
            .into_iter()
            .map(|r| (r.label(), self.0[r as usize].load(Ordering::Relaxed)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utc_and_saturating_counters() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(timestamp(951782400123), "2000-02-29T00:00:00.123Z");
        assert_eq!(timestamp(1791504000000), "2026-10-09T00:00:00.000Z");
        let fresh = crate::metrics::Metrics::default();
        assert!(fresh.render(true).contains("bytes_ingested_total 0\n"));
        let counter = AtomicU64::new(u64::MAX - 2);
        add(&counter, 1);
        assert_eq!(counter.load(Ordering::Relaxed), u64::MAX - 1);
        add(&counter, 9);
        add(&counter, 1);
        assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
        let reasons = Disconnects::default();
        reasons.record(crate::error::DisconnectReason::SlowConsumer);
        assert_eq!(reasons.snapshot()["slow_consumer"], 1);
        assert_eq!(reasons.snapshot().len(), 11);
    }
}
