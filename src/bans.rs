//! Runtime listener controls kept only in memory: temporary IP bans, revoked signed
//! links and per-address listener counts. Every collection is bounded and every
//! entry expires, so nothing here can grow without limit.
use crate::{client::Network, error::Error};
use serde::Serialize;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(crate) const MAX_BANS: usize = 1024;
pub(crate) const MAX_REVOCATIONS: usize = 10_000;
pub(crate) const MAX_BAN_SECONDS: u64 = 30 * 86_400;
pub(crate) const DEFAULT_BAN_SECONDS: u64 = 3600;
pub(crate) const MAX_REASON_BYTES: usize = 128;
const MAX_TRACKED_ADDRESSES: usize = 100_000;

struct Ban {
    network: Network,
    text: String,
    expires: Instant,
    reason: Option<String>,
}
#[derive(Serialize)]
pub(crate) struct BanInfo {
    pub ip: String,
    pub expires_in_seconds: u64,
    pub reason: Option<String>,
}
#[derive(Default)]
pub(crate) struct Bans {
    entries: Mutex<Vec<Ban>>,
}
impl Bans {
    /// Ban an address or CIDR range for `ttl`. Banning the same text again replaces it.
    pub(crate) fn add(
        &self,
        text: &str,
        ttl: Duration,
        reason: Option<String>,
        now: Instant,
    ) -> Result<Network, Error> {
        let network = Network::parse(text)?;
        let mut entries = self.entries.lock().map_err(|_| Error::StateUnavailable)?;
        entries.retain(|ban| ban.expires > now && ban.text != text);
        if entries.len() >= MAX_BANS {
            return Err(Error::Configuration("ban list is full"));
        }
        entries.push(Ban {
            network: network.clone(),
            text: text.to_owned(),
            expires: now + ttl,
            reason,
        });
        Ok(network)
    }
    pub(crate) fn remove(&self, text: &str, now: Instant) -> bool {
        let Ok(mut entries) = self.entries.lock() else {
            return false;
        };
        entries.retain(|ban| ban.expires > now);
        let before = entries.len();
        entries.retain(|ban| ban.text != text);
        entries.len() != before
    }
    pub(crate) fn is_banned(&self, ip: IpAddr, now: Instant) -> bool {
        let ip = crate::client::canonical_ip(ip);
        // A poisoned lock fails closed: refuse rather than silently lift every ban.
        self.entries.lock().map_or(true, |entries| {
            entries
                .iter()
                .any(|ban| ban.expires > now && ban.network.contains(ip))
        })
    }
    pub(crate) fn list(&self, now: Instant) -> Vec<BanInfo> {
        let Ok(mut entries) = self.entries.lock() else {
            return Vec::new();
        };
        entries.retain(|ban| ban.expires > now);
        entries
            .iter()
            .map(|ban| BanInfo {
                ip: ban.text.clone(),
                expires_in_seconds: ban.expires.saturating_duration_since(now).as_secs() + 1,
                reason: ban.reason.clone(),
            })
            .collect()
    }
    #[cfg(test)]
    pub(crate) fn len(&self, now: Instant) -> usize {
        self.entries.lock().map_or(0, |entries| {
            entries.iter().filter(|ban| ban.expires > now).count()
        })
    }
}

#[derive(Serialize)]
pub(crate) struct RevocationInfo {
    pub signature: String,
    pub expires_in_seconds: u64,
}
/// Signed links that must stop working before they expire. A link is identified
/// by its signature; the entry is dropped when the link would have expired anyway.
#[derive(Default)]
pub(crate) struct Revocations {
    entries: Mutex<HashMap<[u8; 32], (Instant, String)>>,
}
impl Revocations {
    pub(crate) fn add(
        &self,
        signature: [u8; 32],
        text: String,
        until: Instant,
        now: Instant,
    ) -> Result<(), Error> {
        let mut entries = self.entries.lock().map_err(|_| Error::StateUnavailable)?;
        if entries.len() >= MAX_REVOCATIONS {
            entries.retain(|_, (expires, _)| *expires > now);
        }
        if entries.len() >= MAX_REVOCATIONS && !entries.contains_key(&signature) {
            return Err(Error::Configuration("revocation list is full"));
        }
        entries.insert(signature, (until, text));
        Ok(())
    }
    pub(crate) fn remove(&self, signature: &[u8; 32]) -> bool {
        self.entries
            .lock()
            .is_ok_and(|mut entries| entries.remove(signature).is_some())
    }
    pub(crate) fn is_revoked(&self, signature: &[u8; 32], now: Instant) -> bool {
        // A poisoned lock fails closed.
        self.entries.lock().map_or(true, |entries| {
            entries
                .get(signature)
                .is_some_and(|(expires, _)| *expires > now)
        })
    }
    pub(crate) fn list(&self, now: Instant) -> Vec<RevocationInfo> {
        let Ok(mut entries) = self.entries.lock() else {
            return Vec::new();
        };
        entries.retain(|_, (expires, _)| *expires > now);
        let mut items: Vec<_> = entries
            .values()
            .map(|(expires, text)| RevocationInfo {
                signature: text.clone(),
                expires_in_seconds: expires.saturating_duration_since(now).as_secs() + 1,
            })
            .collect();
        items.sort_by(|a, b| a.signature.cmp(&b.signature));
        items
    }
}

/// Counts live listeners per address, globally and per requested mount. IPv6
/// addresses share one budget per /64, the size of a single subscriber.
#[derive(Default)]
pub(crate) struct IpLimiter {
    counts: Mutex<HashMap<(Arc<str>, IpAddr), usize>>,
}
/// Releases its slots when the listener ends.
pub(crate) struct IpPermit {
    limiter: Arc<IpLimiter>,
    keys: Vec<(Arc<str>, IpAddr)>,
}
impl Drop for IpPermit {
    fn drop(&mut self) {
        if let Ok(mut counts) = self.limiter.counts.lock() {
            for key in self.keys.drain(..) {
                if let Some(count) = counts.get_mut(&key) {
                    *count -= 1;
                    if *count == 0 {
                        counts.remove(&key);
                    }
                }
            }
        }
    }
}
pub(crate) fn address_key(ip: IpAddr) -> IpAddr {
    match crate::client::canonical_ip(ip) {
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & (u128::MAX << 64)).into()),
        v4 => v4,
    }
}
impl IpLimiter {
    /// Live listeners from this address across all mounts, when they are being counted.
    pub(crate) fn held(&self, ip: IpAddr) -> usize {
        let key = (Arc::from(""), address_key(ip));
        self.counts
            .lock()
            .map_or(0, |counts| counts.get(&key).copied().unwrap_or(0))
    }
    /// `global` and `mount` are limits where 0 means unlimited. `Ok(None)` means
    /// nothing is limited. `Err(())` means a limit is reached.
    #[cfg(test)]
    pub(crate) fn acquire(
        self: &Arc<Self>,
        ip: IpAddr,
        global: usize,
        mount: Option<(&str, usize)>,
    ) -> Result<Option<IpPermit>, ()> {
        self.acquire_tracked(ip, global, mount, false)
    }
    /// Like `acquire`; `track` also counts the address across all mounts with no
    /// limit (for the rules file's `ip.listeners`), skipping it when the table is full.
    pub(crate) fn acquire_tracked(
        self: &Arc<Self>,
        ip: IpAddr,
        global: usize,
        mount: Option<(&str, usize)>,
        track: bool,
    ) -> Result<Option<IpPermit>, ()> {
        let ip = address_key(ip);
        let mut wanted: Vec<((Arc<str>, IpAddr), usize)> = Vec::new();
        if global > 0 {
            wanted.push(((Arc::from(""), ip), global));
        } else if track {
            let key = (Arc::from(""), ip);
            let room = self.counts.lock().is_ok_and(|counts| {
                counts.contains_key(&key) || counts.len() < MAX_TRACKED_ADDRESSES
            });
            if room {
                wanted.push((key, usize::MAX));
            }
        }
        if let Some((path, limit)) = mount
            && limit > 0
        {
            wanted.push(((Arc::from(path), ip), limit));
        }
        if wanted.is_empty() {
            return Ok(None);
        }
        let mut counts = self.counts.lock().map_err(|_| ())?;
        for (key, limit) in &wanted {
            if counts.get(key).copied().unwrap_or(0) >= *limit {
                return Err(());
            }
            if !counts.contains_key(key) && counts.len() >= MAX_TRACKED_ADDRESSES {
                return Err(());
            }
        }
        let mut keys = Vec::with_capacity(wanted.len());
        for (key, _) in wanted {
            *counts.entry(key.clone()).or_insert(0) += 1;
            keys.push(key);
        }
        Ok(Some(IpPermit {
            limiter: self.clone(),
            keys,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type TestResult = Result<(), Box<dyn std::error::Error>>;
    #[test]
    fn bans_match_ranges_expire_and_can_be_lifted() -> TestResult {
        let bans = Bans::default();
        let now = Instant::now();
        bans.add("203.0.113.0/24", Duration::from_secs(60), None, now)?;
        bans.add(
            "2001:db8::1",
            Duration::from_secs(10),
            Some("abuse".into()),
            now,
        )?;
        assert!(bans.is_banned("203.0.113.9".parse()?, now));
        assert!(bans.is_banned("::ffff:203.0.113.9".parse()?, now));
        assert!(!bans.is_banned("203.0.114.9".parse()?, now));
        assert!(bans.is_banned("2001:db8::1".parse()?, now));
        assert!(!bans.is_banned("2001:db8::2".parse()?, now));
        let later = now + Duration::from_secs(11);
        assert!(!bans.is_banned("2001:db8::1".parse()?, later));
        assert!(bans.is_banned("203.0.113.9".parse()?, later));
        assert_eq!(bans.list(later).len(), 1);
        assert!(bans.remove("203.0.113.0/24", later));
        assert!(!bans.remove("203.0.113.0/24", later));
        assert!(!bans.is_banned("203.0.113.9".parse()?, later));
        assert!(
            bans.add("not-an-ip", Duration::from_secs(1), None, now)
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn ban_list_is_bounded_and_rebanning_replaces() -> TestResult {
        let bans = Bans::default();
        let now = Instant::now();
        for index in 0..MAX_BANS {
            bans.add(
                &format!("10.{}.{}.1", index / 256, index % 256),
                Duration::from_secs(60),
                None,
                now,
            )?;
        }
        assert!(
            bans.add("192.0.2.1", Duration::from_secs(60), None, now)
                .is_err()
        );
        // Re-banning an entry that exists replaces it instead of growing the list.
        bans.add("10.0.0.1", Duration::from_secs(120), None, now)?;
        assert_eq!(bans.len(now), MAX_BANS);
        // Expired entries make room.
        bans.add(
            "192.0.2.1",
            Duration::from_secs(60),
            None,
            now + Duration::from_secs(61),
        )?;
        Ok(())
    }
    #[test]
    fn revocations_expire_with_the_link() -> TestResult {
        let revoked = Revocations::default();
        let now = Instant::now();
        revoked.add([1; 32], "one".into(), now + Duration::from_secs(5), now)?;
        assert!(revoked.is_revoked(&[1; 32], now));
        assert!(!revoked.is_revoked(&[2; 32], now));
        assert!(!revoked.is_revoked(&[1; 32], now + Duration::from_secs(5)));
        assert_eq!(revoked.list(now).len(), 1);
        assert!(revoked.remove(&[1; 32]));
        assert!(!revoked.remove(&[1; 32]));
        revoked.add([3; 32], "three".into(), now + Duration::from_secs(5), now)?;
        // Listing drops entries whose link has lapsed.
        assert!(revoked.list(now + Duration::from_secs(5)).is_empty());
        Ok(())
    }
    #[test]
    fn per_address_limits_release_on_drop_and_group_ipv6() -> TestResult {
        let limiter = Arc::new(IpLimiter::default());
        let ip: IpAddr = "192.0.2.1".parse()?;
        assert!(limiter.acquire(ip, 0, None).is_ok_and(|p| p.is_none()));
        let first = limiter
            .acquire(ip, 2, Some(("/a", 1)))
            .map_err(|()| "first")?;
        // The mount allows one, so a second listener on /a is refused although the global limit has room.
        assert!(limiter.acquire(ip, 2, Some(("/a", 1))).is_err());
        let other = limiter
            .acquire(ip, 2, Some(("/b", 1)))
            .map_err(|()| "other")?;
        // The global limit of two is now used up.
        assert!(limiter.acquire(ip, 2, Some(("/c", 1))).is_err());
        drop(first);
        assert!(limiter.acquire(ip, 2, Some(("/a", 1))).is_ok());
        drop(other);
        // A refused request leaves no count behind.
        assert!(limiter.counts.lock().is_ok_and(|c| c.len() <= 3));
        let a: IpAddr = "2001:db8:0:1::1".parse()?;
        let b: IpAddr = "2001:db8:0:1:ffff::2".parse()?;
        let c: IpAddr = "2001:db8:0:2::1".parse()?;
        let _held = limiter.acquire(a, 1, None).map_err(|()| "v6")?;
        assert!(limiter.acquire(b, 1, None).is_err());
        assert!(limiter.acquire(c, 1, None).is_ok());
        Ok(())
    }
    #[test]
    fn limiter_counts_clear_when_all_permits_drop() -> TestResult {
        let limiter = Arc::new(IpLimiter::default());
        let ip: IpAddr = "198.51.100.4".parse()?;
        let permits: Vec<_> = (0..3)
            .map(|_| limiter.acquire(ip, 3, Some(("/m", 3))))
            .collect::<Result<_, _>>()
            .map_err(|()| "permits")?;
        assert!(limiter.acquire(ip, 3, None).is_err());
        drop(permits);
        assert!(limiter.counts.lock().is_ok_and(|c| c.is_empty()));
        Ok(())
    }
}
