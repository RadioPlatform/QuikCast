//! IP lists for the rules language: compact sorted ranges, strict file parsing,
//! and remote lists that a background task refreshes. Requests only ever read an
//! already-built [`RangeSet`] through an atomic pointer; nothing here blocks them.
use crate::{client::Network, error::Error};
use arc_swap::ArcSwap;
use sha2::{Digest, Sha256};
use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(crate) const MAX_LIST_ENTRIES: usize = 1_000_000;
pub(crate) const MAX_LIST_BYTES: usize = 16 * 1024 * 1024;
/// Retry delay after a failed download, unless `every` is shorter.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(300);

/// One IP address or CIDR network as an inclusive numeric range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IpRange {
    V4(u32, u32),
    V6(u128, u128),
}
impl IpRange {
    pub(crate) fn parse(text: &str) -> Result<Self, Error> {
        let (address, prefix) = Network::parse(text)?.parts();
        Ok(match address {
            IpAddr::V4(ip) => {
                let start = u32::from(ip);
                let span = u32::MAX.checked_shr(u32::from(prefix)).unwrap_or(0);
                Self::V4(start, start | span)
            }
            IpAddr::V6(ip) => {
                let start = u128::from(ip);
                let span = u128::MAX.checked_shr(u32::from(prefix)).unwrap_or(0);
                Self::V6(start, start | span)
            }
        })
    }
    pub(crate) fn contains(&self, ip: IpAddr) -> bool {
        match (self, crate::client::canonical_ip(ip)) {
            (Self::V4(lo, hi), IpAddr::V4(ip)) => (*lo..=*hi).contains(&u32::from(ip)),
            (Self::V6(lo, hi), IpAddr::V6(ip)) => (*lo..=*hi).contains(&u128::from(ip)),
            _ => false,
        }
    }
}

/// Sorted, merged, non-overlapping ranges. A lookup is one binary search, so its
/// cost hardly changes between ten entries and a million.
#[derive(Default, Debug)]
pub(crate) struct RangeSet {
    v4: Box<[(u32, u32)]>,
    v6: Box<[(u128, u128)]>,
    /// Entries as written (before merging), for reporting and the shrink guard.
    entries: usize,
}
fn merge<T: Ord + Copy>(mut ranges: Vec<(T, T)>, next: impl Fn(T) -> Option<T>) -> Box<[(T, T)]> {
    ranges.sort_unstable();
    let mut merged: Vec<(T, T)> = Vec::with_capacity(ranges.len());
    for (lo, hi) in ranges {
        if let Some(last) = merged.last_mut()
            && next(last.1).is_none_or(|after| lo <= after)
        {
            last.1 = last.1.max(hi);
            continue;
        }
        merged.push((lo, hi));
    }
    merged.into_boxed_slice()
}
impl RangeSet {
    pub(crate) fn new(ranges: &[IpRange]) -> Self {
        let mut v4 = Vec::new();
        let mut v6 = Vec::new();
        for range in ranges {
            match *range {
                IpRange::V4(lo, hi) => v4.push((lo, hi)),
                IpRange::V6(lo, hi) => v6.push((lo, hi)),
            }
        }
        Self {
            v4: merge(v4, |v| v.checked_add(1)),
            v6: merge(v6, |v| v.checked_add(1)),
            entries: ranges.len(),
        }
    }
    pub(crate) fn len(&self) -> usize {
        self.entries
    }
    pub(crate) fn contains(&self, ip: IpAddr) -> bool {
        fn find<T: Ord + Copy>(ranges: &[(T, T)], value: T) -> bool {
            let index = ranges.partition_point(|(lo, _)| *lo <= value);
            index > 0 && ranges[index - 1].1 >= value
        }
        match crate::client::canonical_ip(ip) {
            IpAddr::V4(ip) => find(&self.v4, u32::from(ip)),
            IpAddr::V6(ip) => find(&self.v6, u128::from(ip)),
        }
    }
}

/// Parse list text strictly: one address or CIDR per line, `#` and `;` start comments,
/// and only the first word of a line counts (so `1.2.3.0/24 ; SBL123` is accepted).
pub(crate) fn parse_list(text: &str, origin: &str) -> Result<Vec<IpRange>, Error> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut ranges = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split(['#', ';']).next().unwrap_or("").trim();
        let Some(word) = line.split_ascii_whitespace().next() else {
            continue;
        };
        let range = IpRange::parse(word).map_err(|_| {
            Error::AccessConfiguration(format!(
                "{origin}:{}: invalid IP/CIDR {:?}",
                index + 1,
                truncate(word)
            ))
        })?;
        if ranges.len() >= MAX_LIST_ENTRIES {
            return Err(Error::AccessConfiguration(format!(
                "{origin}: more than {MAX_LIST_ENTRIES} entries"
            )));
        }
        ranges.push(range);
    }
    Ok(ranges)
}
fn truncate(word: &str) -> &str {
    match word.char_indices().nth(64) {
        Some((at, _)) => &word[..at],
        None => word,
    }
}
fn decode(bytes: &[u8], origin: &str) -> Result<RangeSet, Error> {
    if bytes.len() > MAX_LIST_BYTES {
        return Err(Error::AccessConfiguration(format!(
            "{origin}: larger than {MAX_LIST_BYTES} bytes"
        )));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::AccessConfiguration(format!("{origin}: not valid UTF-8")))?;
    Ok(RangeSet::new(&parse_list(text, origin)?))
}
pub(crate) fn read_file(path: &Path) -> Result<RangeSet, Error> {
    let origin = path.display().to_string();
    let bytes = crate::secrets::read(path, "load", MAX_LIST_BYTES)?;
    decode(&bytes, &origin)
}

/// What a download produced, before it is applied to a [`Remote`].
pub(crate) enum Download {
    NotModified,
    Body {
        bytes: bytes::Bytes,
        etag: Option<http::HeaderValue>,
        last_modified: Option<http::HeaderValue>,
    },
    Failed(String),
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Applied {
    Updated,
    Unchanged,
    Failed,
    Rejected,
}

struct RemoteState {
    etag: Option<http::HeaderValue>,
    last_modified: Option<http::HeaderValue>,
    loaded_at: Option<u64>,
    changed_at: Option<u64>,
    last_error: Option<String>,
    next: Instant,
    in_flight: bool,
}
/// A list loaded from a URL. Shared between snapshots while its URL and options stay
/// the same, so a reload keeps its data and its conditional-request state.
pub(crate) struct Remote {
    pub(crate) url: String,
    pub(crate) every: Duration,
    pub(crate) max_drop: u8,
    token: Option<http::HeaderValue>,
    pub(crate) key: [u8; 32],
    cache: Option<PathBuf>,
    pub(crate) data: ArcSwap<RangeSet>,
    state: Mutex<RemoteState>,
}
#[derive(serde::Serialize)]
pub(crate) struct RemoteInfo {
    pub source: String,
    pub entries: usize,
    pub loaded_at: Option<u64>,
    pub changed_at: Option<u64>,
    pub last_error: Option<String>,
}
impl Remote {
    pub(crate) fn key(url: &str, every: Duration, max_drop: u8, token: Option<&[u8]>) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(url.as_bytes());
        hash.update([0]);
        hash.update(every.as_secs().to_le_bytes());
        hash.update([max_drop]);
        if let Some(token) = token {
            hash.update([1]);
            hash.update(Sha256::digest(token));
        }
        hash.finalize().into()
    }
    pub(crate) fn new(
        url: String,
        every: Duration,
        max_drop: u8,
        token: Option<Vec<u8>>,
        cache_dir: Option<&Path>,
    ) -> Result<Self, Error> {
        let key = Self::key(&url, every, max_drop, token.as_deref());
        let token = token
            .map(|t| {
                let mut value = http::HeaderValue::from_bytes(&[b"Bearer ", t.as_slice()].concat())
                    .map_err(|_| Error::Configuration("load token_file: invalid token"))?;
                value.set_sensitive(true);
                Ok::<_, Error>(value)
            })
            .transpose()?;
        let cache = cache_dir.map(|dir| {
            let name: [u8; 32] = Sha256::digest(url.as_bytes()).into();
            dir.join(format!("list-{}.txt", hex(&name[..12])))
        });
        let (data, loaded_at) = match cache.as_deref().filter(|p| p.exists()) {
            Some(path) => match read_file(path) {
                Ok(set) => (set, Some(crate::management::unix_ms())),
                Err(error) => {
                    tracing::warn!(list = %redact(&url), %error, "ignoring unreadable cached list");
                    (RangeSet::default(), None)
                }
            },
            None => (RangeSet::default(), None),
        };
        Ok(Self {
            url,
            every,
            max_drop,
            token,
            key,
            cache,
            data: ArcSwap::from_pointee(data),
            state: Mutex::new(RemoteState {
                etag: None,
                last_modified: None,
                loaded_at,
                changed_at: None,
                last_error: None,
                next: Instant::now(),
                in_flight: false,
            }),
        })
    }
    /// Claim the next download if it is due; the caller must call [`Self::apply`].
    pub(crate) fn claim(&self, now: Instant) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.in_flight || state.next > now {
            return false;
        }
        state.in_flight = true;
        true
    }
    pub(crate) fn info(&self) -> RemoteInfo {
        let state = self.state.lock().ok();
        RemoteInfo {
            source: redact(&self.url),
            entries: self.data.load().len(),
            loaded_at: state.as_ref().and_then(|s| s.loaded_at),
            changed_at: state.as_ref().and_then(|s| s.changed_at),
            last_error: state.and_then(|s| s.last_error.clone()),
        }
    }
    fn jittered(&self) -> Duration {
        let mut bytes = [0; 4];
        let _ = getrandom::fill(&mut bytes);
        // ±10 % of the interval.
        let fraction = f64::from(u32::from_le_bytes(bytes)) / f64::from(u32::MAX);
        self.every.mul_f64(0.9 + 0.2 * fraction)
    }
    /// Apply a finished download: swap in a good list, keep the old one otherwise.
    pub(crate) fn apply(&self, download: Download, now: Instant) -> Applied {
        let (result, error) = match download {
            Download::NotModified => (Applied::Unchanged, None),
            Download::Failed(reason) => (Applied::Failed, Some(reason)),
            Download::Body {
                bytes,
                etag,
                last_modified,
            } => match decode(&bytes, "download") {
                Err(error) => (Applied::Failed, Some(error.to_string())),
                Ok(set) => {
                    let old = self.data.load().len();
                    let floor = old as u128 * u128::from(100 - self.max_drop.min(100));
                    if self.max_drop < 100 && (set.len() as u128) * 100 < floor {
                        (
                            Applied::Rejected,
                            Some(format!(
                                "new version has {} entries, down from {old}; more than max_drop {}%",
                                set.len(),
                                self.max_drop
                            )),
                        )
                    } else {
                        if let Ok(mut state) = self.state.lock() {
                            state.etag = etag;
                            state.last_modified = last_modified;
                        }
                        if let Some(path) = &self.cache
                            && let Err(error) = write_cache(path, &bytes)
                        {
                            tracing::warn!(list = %redact(&self.url), %error, "could not save list to rules_cache_dir");
                        }
                        self.data.store(Arc::new(set));
                        (Applied::Updated, None)
                    }
                }
            },
        };
        let wait = if error.is_some() {
            self.every.min(RETRY_AFTER_FAILURE)
        } else {
            self.jittered()
        };
        if let Ok(mut state) = self.state.lock() {
            let stamp = crate::management::unix_ms();
            state.in_flight = false;
            state.next = now + wait;
            match &error {
                None => {
                    state.loaded_at = Some(stamp);
                    state.last_error = None;
                    if result == Applied::Updated {
                        state.changed_at = Some(stamp);
                    }
                }
                Some(reason) => state.last_error = Some(reason.clone()),
            }
        }
        match &error {
            Some(reason) => {
                tracing::warn!(list = %redact(&self.url), reason = %reason, "list download not applied; keeping the previous copy")
            }
            None if result == Applied::Updated => {
                tracing::info!(list = %redact(&self.url), entries = self.data.load().len(), "list updated")
            }
            None => {}
        }
        result
    }
    /// Download the list once. Every hop must be public and the final one HTTPS.
    pub(crate) async fn download(
        &self,
        transport: &crate::relay::transport::Transport,
        own: [std::net::SocketAddr; 2],
    ) -> Download {
        use crate::relay::{Failure, config::Endpoint, transport::Reach};
        let Ok(endpoint) = Endpoint::parse(&self.url) else {
            return Download::Failed("invalid URL".into());
        };
        let mut config = crate::relay::config::RelayConfig {
            connect_timeout_ms: 10_000,
            header_timeout_ms: 10_000,
            audio_timeout_ms: 30_000,
            max_redirects: 3,
            ..Default::default()
        };
        if let Ok(state) = self.state.lock() {
            if let Some(etag) = state.etag.as_ref().and_then(|v| v.to_str().ok()) {
                config
                    .extra_headers
                    .push(("if-none-match".into(), etag.into()));
            }
            if let Some(date) = state.last_modified.as_ref().and_then(|v| v.to_str().ok()) {
                config
                    .extra_headers
                    .push(("if-modified-since".into(), date.into()));
            }
        }
        let scope = crate::relay::transport::TaskScope::default();
        let result = async {
            let response = transport
                .open_with(
                    &endpoint,
                    &config,
                    self.token.as_ref(),
                    &scope,
                    own,
                    Reach::PublicOnly,
                )
                .await;
            let response = match response {
                Ok(response) => response,
                Err(Failure::Status(304)) => return Download::NotModified,
                Err(Failure::Status(code)) => {
                    return Download::Failed(format!("HTTP status {code}"));
                }
                Err(Failure::Blocked) => {
                    return Download::Failed("address is not public".into());
                }
                Err(failure) => return Download::Failed(format!("{failure:?}").to_lowercase()),
            };
            let secure = response
                .extensions()
                .get::<crate::relay::transport::Resolved>()
                .is_some_and(|r| r.endpoint.tls);
            if !secure {
                return Download::Failed("redirected away from HTTPS".into());
            }
            let etag = response.headers().get(http::header::ETAG).cloned();
            let last_modified = response.headers().get(http::header::LAST_MODIFIED).cloned();
            match crate::relay::transport::read_limited(
                response.into_body(),
                MAX_LIST_BYTES,
                Duration::from_secs(30),
            )
            .await
            {
                Ok(bytes) => Download::Body {
                    bytes,
                    etag,
                    last_modified,
                },
                Err(Failure::Media) => {
                    Download::Failed(format!("larger than {MAX_LIST_BYTES} bytes"))
                }
                Err(failure) => Download::Failed(format!("{failure:?}").to_lowercase()),
            }
        }
        .await;
        scope.close().await;
        result
    }
}
fn write_cache(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let temp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&temp, path)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
/// A list URL safe to log or show: no userinfo, query or fragment.
pub(crate) fn redact(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    match base.split_once("://") {
        Some((scheme, rest)) => {
            let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
            format!("{scheme}://{rest}")
        }
        None => base.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn ranges_merge_and_match_both_families() -> TestResult {
        let ranges = parse_list(
            "\u{feff}# comment\n10.0.0.0/9\n10.128.0.0/9 ; SBL1\n\n192.0.2.7\n2001:db8::/32\n::ffff:198.51.100.1\n",
            "t",
        )?;
        let set = RangeSet::new(&ranges);
        assert_eq!(set.len(), 5);
        assert_eq!(set.v4.len(), 3, "adjacent /9s merge into one /8");
        for (ip, expected) in [
            ("10.0.0.0", true),
            ("10.255.255.255", true),
            ("11.0.0.0", false),
            ("192.0.2.7", true),
            ("192.0.2.8", false),
            ("198.51.100.1", true),
            ("::ffff:192.0.2.7", true),
            ("2001:db8:ffff::1", true),
            ("2001:db9::", false),
        ] {
            assert_eq!(set.contains(ip.parse()?), expected, "{ip}");
        }
        Ok(())
    }

    #[test]
    fn whole_address_space_and_edges() -> TestResult {
        let set = RangeSet::new(&[IpRange::parse("0.0.0.0/0")?, IpRange::parse("::/0")?]);
        assert!(set.contains("255.255.255.255".parse()?));
        assert!(set.contains("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff".parse()?));
        let set = RangeSet::new(&[
            IpRange::parse("255.255.255.255")?,
            IpRange::parse("255.255.255.0/24")?,
        ]);
        assert!(set.contains("255.255.255.255".parse()?));
        assert!(!set.contains("255.255.254.255".parse()?));
        Ok(())
    }

    #[test]
    fn invalid_lines_name_their_line() {
        let error = parse_list("192.0.2.1\nnot-an-ip\n", "lists/x.txt")
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(error.contains("lists/x.txt:2"), "{error}");
    }

    #[test]
    fn remote_keeps_old_copy_on_failure_and_large_drops() -> TestResult {
        let remote = Remote::new(
            "https://lists.example/x".into(),
            Duration::from_secs(3600),
            50,
            None,
            None,
        )?;
        let now = Instant::now();
        let body = |text: &str| Download::Body {
            bytes: bytes::Bytes::from(text.to_owned()),
            etag: None,
            last_modified: None,
        };
        let ten: String = (1..=10).map(|i| format!("192.0.2.{i}\n")).collect();
        assert!(remote.claim(now));
        assert!(!remote.claim(now), "one download at a time");
        assert_eq!(remote.apply(body(&ten), now), Applied::Updated);
        assert_eq!(remote.data.load().len(), 10);
        assert!(!remote.claim(now), "next download waits for the interval");
        let later = now + Duration::from_secs(4000);
        assert!(remote.claim(later));
        assert_eq!(remote.apply(body("192.0.2.1\n"), later), Applied::Rejected);
        assert_eq!(remote.data.load().len(), 10);
        assert!(remote.info().last_error.is_some());
        assert_eq!(
            remote.apply(body("192.0.2.1\nbad\n"), later),
            Applied::Failed
        );
        assert_eq!(
            remote.apply(Download::Failed("dns".into()), later),
            Applied::Failed
        );
        assert_eq!(remote.data.load().len(), 10);
        let six: String = (1..=6).map(|i| format!("192.0.2.{i}\n")).collect();
        assert_eq!(remote.apply(body(&six), later), Applied::Updated);
        assert_eq!(
            remote.apply(Download::NotModified, later),
            Applied::Unchanged
        );
        assert!(remote.info().last_error.is_none());
        Ok(())
    }

    #[test]
    fn cache_survives_restart() -> TestResult {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir = std::env::temp_dir().join(format!("quikcast-lists-{}", u64::from_le_bytes(id)));
        std::fs::create_dir(&dir)?;
        let make = || {
            Remote::new(
                "https://lists.example/y".into(),
                Duration::from_secs(3600),
                50,
                None,
                Some(&dir),
            )
        };
        let first = make()?;
        first.claim(Instant::now());
        first.apply(
            Download::Body {
                bytes: bytes::Bytes::from_static(b"203.0.113.0/24\n"),
                etag: None,
                last_modified: None,
            },
            Instant::now(),
        );
        let second = make()?;
        assert!(second.data.load().contains("203.0.113.9".parse()?));
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn redaction_hides_credentials_and_queries() {
        assert_eq!(
            redact("https://user:pass@lists.example/a.txt?key=secret#x"),
            "https://lists.example/a.txt"
        );
    }
}
