//! Connection rates per address for `ip.rate(window)`. A sliding-window estimate
//! per (address, window): this window's count plus the previous window's count
//! weighted by how much of it still overlaps. Bounded; when full, new addresses
//! are not tracked and count as 1 (fail open), never refused for lack of space.
use std::{collections::HashMap, net::IpAddr, sync::Mutex, time::Instant};

const MAX_TRACKED: usize = 100_000;
pub(crate) const MAX_WINDOWS: usize = 8;

struct Counter {
    index: u64,
    current: u32,
    previous: u32,
}

pub(crate) struct Rates {
    started: Instant,
    counters: Mutex<HashMap<(IpAddr, u32), Counter>>,
}
impl Default for Rates {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            counters: Mutex::new(HashMap::new()),
        }
    }
}
impl Rates {
    /// Count one connection from `ip` and return the estimate for each of `windows`
    /// (seconds), this connection included.
    pub(crate) fn hit(&self, ip: IpAddr, windows: &[u32], now: Instant) -> [u64; MAX_WINDOWS] {
        let mut out = [1; MAX_WINDOWS];
        let ip = crate::bans::address_key(ip);
        let elapsed = now.saturating_duration_since(self.started).as_millis() as u64;
        let Ok(mut counters) = self.counters.lock() else {
            return out;
        };
        for (slot, window) in windows.iter().take(MAX_WINDOWS).enumerate() {
            let length = u64::from(*window) * 1000;
            let index = elapsed / length;
            let key = (ip, *window);
            if !counters.contains_key(&key) && counters.len() >= MAX_TRACKED {
                counters.retain(|(_, w), c| c.index + 1 >= elapsed / (u64::from(*w) * 1000));
                if counters.len() >= MAX_TRACKED {
                    continue;
                }
            }
            let counter = counters.entry(key).or_insert(Counter {
                index,
                current: 0,
                previous: 0,
            });
            if counter.index != index {
                counter.previous = if counter.index + 1 == index {
                    counter.current
                } else {
                    0
                };
                counter.current = 0;
                counter.index = index;
            }
            counter.current = counter.current.saturating_add(1);
            let overlap = 1.0 - (elapsed % length) as f64 / length as f64;
            out[slot] =
                u64::from(counter.current) + (f64::from(counter.previous) * overlap).round() as u64;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn counts_rise_and_fade_per_address() -> Result<(), Box<dyn std::error::Error>> {
        let rates = Rates::default();
        let start = rates.started;
        let ip: IpAddr = "203.0.113.7".parse()?;
        let other: IpAddr = "203.0.113.8".parse()?;
        for n in 1..=5 {
            assert_eq!(rates.hit(ip, &[60], start + Duration::from_secs(1))[0], n);
        }
        assert_eq!(
            rates.hit(other, &[60], start + Duration::from_secs(1))[0],
            1
        );
        // Halfway into the next window, half of the previous five still count.
        let later = rates.hit(ip, &[60], start + Duration::from_secs(90))[0];
        assert_eq!(later, 1 + 3);
        // Two windows later, the old connections are gone.
        assert_eq!(rates.hit(ip, &[60], start + Duration::from_secs(250))[0], 1);
        // IPv6 addresses in one /64 share a count.
        let a: IpAddr = "2001:db8::1".parse()?;
        let b: IpAddr = "2001:db8::2".parse()?;
        rates.hit(a, &[10], start);
        assert_eq!(rates.hit(b, &[10], start)[0], 2);
        Ok(())
    }
}
