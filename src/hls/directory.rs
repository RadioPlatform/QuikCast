//! HLS served from a directory written by an external muxer (for example Liquidsoap
//! `output.file.hls`). Each subdirectory of the root is one stream.
//!
//! Every request opens the file afresh and reads from that one descriptor, so an
//! atomic replace (write temp file, rename over the playlist) can never produce a
//! mix of old and new bytes. Only regular files with an HLS extension that resolve
//! inside the stream's own directory are served; dotfiles are never served.
//!
//! Responses with the same content share one copy in memory. Copies are limited to
//! `allocation_budget` in total, counted apart from ingested segments, so slow clients
//! can neither multiply a file nor keep an encoder from uploading.

use super::{
    budget::{Budget, Charge},
    format::Kind,
};
use crate::{error::Error, metrics::Metrics};
use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Largest file served from a directory.
pub(super) const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Deepest path below a stream directory.
const MAX_DEPTH: usize = 4;
const MAX_CONCURRENT_READS: usize = 16;
const MAX_CLIENTS_PER_STREAM: usize = 65_536;
/// Listener sessions kept per stream; the least recently active are evicted first.
const MAX_SESSIONS_PER_STREAM: usize = 10_000;
const MAX_USER_AGENT_BYTES: usize = 256;
const PLAYLIST_MIME: &str = "application/vnd.apple.mpegurl";

/// Bookkeeping charged with each file held in memory.
const FILE_OVERHEAD: usize = 256;

/// File contents held while at least one response is sending them.
struct Shared {
    bytes: Vec<u8>,
    _charge: Charge,
}
struct Holder(Arc<Shared>);
impl AsRef<[u8]> for Holder {
    fn as_ref(&self) -> &[u8] {
        &self.0.bytes
    }
}

/// One file as read from disk, before it is shared.
struct Contents {
    bytes: Vec<u8>,
    digest: [u8; 32],
    mime: &'static str,
    kind: Kind,
}

pub(super) struct Loaded {
    pub bytes: Bytes,
    pub tag: String,
    pub mime: &'static str,
    pub kind: Kind,
}

/// Content type and kind for an allowed HLS extension; `None` for everything else.
pub(super) fn content(name: &str) -> Option<(&'static str, Kind)> {
    let (_, extension) = name.rsplit_once('.')?;
    match extension.to_ascii_lowercase().as_str() {
        "m3u8" => Some((PLAYLIST_MIME, Kind::Playlist)),
        "mpd" => Some((super::dash::MPD_MIME, Kind::Playlist)),
        "ts" => Some(("video/mp2t", Kind::MediaSegment)),
        "m4s" => Some(("audio/mp4", Kind::MediaSegment)),
        "aac" => Some(("audio/aac", Kind::MediaSegment)),
        "mp3" => Some(("audio/mpeg", Kind::MediaSegment)),
        "mp4" => Some(("audio/mp4", Kind::Initialization)),
        _ => None,
    }
}

fn component_ok(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'~'))
}

/// Request path below the stream directory is acceptable: bounded depth, no dotfiles
/// or traversal components, and a file name with an allowed extension.
pub(super) fn path_ok(parts: &[&str]) -> bool {
    !parts.is_empty()
        && parts.len() <= MAX_DEPTH
        && parts.iter().all(|part| component_ok(part))
        && parts.last().is_some_and(|name| content(name).is_some())
}

/// One HLS client, identified by a hash of its address and user agent.
struct Session {
    ip: IpAddr,
    user_agent: Option<Box<str>>,
    first: Instant,
    last: Instant,
    playlist_requests: u64,
    segment_requests: u64,
    bytes: u64,
}

struct StreamStats {
    clients: HashMap<IpAddr, Instant>,
    sessions: HashMap<u64, Session>,
    swept: Instant,
    playlist_requests: u64,
    segment_requests: u64,
}
impl StreamStats {
    fn new(now: Instant) -> Self {
        Self {
            clients: HashMap::new(),
            sessions: HashMap::new(),
            swept: now,
            playlist_requests: 0,
            segment_requests: 0,
        }
    }
}

pub(super) struct Directory {
    root: PathBuf,
    window: Duration,
    session_timeout: Duration,
    reads: Arc<tokio::sync::Semaphore>,
    budget: Arc<Budget>,
    metrics: Arc<Metrics>,
    /// Contents now being sent, by digest.
    files: Mutex<HashMap<[u8; 32], Weak<Shared>>>,
    /// The outer lock is only written when a stream is first seen; requests take the
    /// read lock and then contend only on their own stream.
    stats: RwLock<HashMap<String, Arc<Mutex<StreamStats>>>>,
}

#[derive(serde::Serialize)]
pub(crate) struct DirectoryStreamInfo {
    pub name: String,
    pub source: &'static str,
    pub state: &'static str,
    pub playlist_count: usize,
    pub retained_bytes: u64,
    pub active_listeners: usize,
    pub listener_window_seconds: u64,
    pub active_sessions: usize,
    pub session_timeout_seconds: u64,
    pub playlist_requests: u64,
    pub segment_requests: u64,
}

/// One active HLS listener session of a directory stream.
#[derive(serde::Serialize)]
pub(crate) struct SessionInfo {
    pub id: String,
    pub ip: IpAddr,
    pub user_agent: Option<String>,
    /// ISO 3166-1 alpha-2 code; filled in by the caller, `None` when unknown.
    pub country: Option<String>,
    pub first_seen: u64,
    pub last_seen: u64,
    pub duration_seconds: u64,
    pub playlist_requests: u64,
    pub segment_requests: u64,
    pub bytes_served: u64,
}

fn session_key(ip: IpAddr, user_agent: Option<&str>) -> u64 {
    let mut hash = Sha256::new();
    match ip {
        IpAddr::V4(ip) => hash.update(ip.octets()),
        IpAddr::V6(ip) => hash.update(ip.octets()),
    }
    hash.update([0]);
    hash.update(user_agent.unwrap_or("").as_bytes());
    let digest = hash.finalize();
    u64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

fn truncated(user_agent: &str) -> &str {
    let mut end = user_agent.len().min(MAX_USER_AGENT_BYTES);
    while !user_agent.is_char_boundary(end) {
        end -= 1;
    }
    &user_agent[..end]
}

impl Directory {
    pub(super) fn new(
        root: PathBuf,
        window_secs: u64,
        session_timeout_secs: u64,
        budget: Arc<Budget>,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            root,
            window: Duration::from_secs(window_secs),
            session_timeout: Duration::from_secs(session_timeout_secs),
            reads: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_READS)),
            budget,
            metrics,
            files: Mutex::new(HashMap::new()),
            stats: RwLock::new(HashMap::new()),
        }
    }

    fn stream_stats(&self, stream: &str) -> Option<Arc<Mutex<StreamStats>>> {
        self.stats.read().ok()?.get(stream).cloned()
    }

    pub(super) async fn load(&self, stream: &str, rel: &[&str]) -> Result<Loaded, Error> {
        if !path_ok(rel) {
            return Err(Error::NotFound);
        }
        let permit = self
            .reads
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::StateUnavailable)?;
        let root = self.root.clone();
        let stream = stream.to_owned();
        let rel: Vec<String> = rel.iter().map(|part| (*part).to_owned()).collect();
        // The permit travels with the bytes: they are uncharged until shared, and a client
        // that goes away does not stop the read.
        let (_permit, contents) = tokio::task::spawn_blocking(move || {
            let mut result = read(&root, &stream, &rel);
            // The documented master name falls back to the muxer's own `<stream>.m3u8`.
            if matches!(result, Err(Error::NotFound)) && rel == ["master.m3u8"] {
                result = read(&root, &stream, &[format!("{stream}.m3u8")]);
            }
            (permit, result)
        })
        .await
        .map_err(|_| Error::StateUnavailable)?;
        self.share(contents?)
    }

    /// Use the copy another response is already sending, or charge for a new one.
    fn share(&self, contents: Contents) -> Result<Loaded, Error> {
        let Contents {
            bytes,
            digest,
            mime,
            kind,
        } = contents;
        let tag = format!(
            "\"d-{:x}\"",
            u128::from_be_bytes(digest[..16].try_into().map_err(|_| Error::NotFound)?)
        );
        let mut files = self.files.lock().map_err(|_| Error::StateUnavailable)?;
        let shared = match files.get(&digest).and_then(Weak::upgrade) {
            Some(shared) => shared,
            None => {
                let charge = Charge::new(
                    &self.budget,
                    None,
                    bytes.capacity().saturating_add(FILE_OVERHEAD),
                    &self.metrics,
                )?;
                let shared = Arc::new(Shared {
                    bytes,
                    _charge: charge,
                });
                // Forget finished files whenever the table would have to grow.
                if files.len() == files.capacity() {
                    files.retain(|_, file| file.strong_count() > 0);
                }
                files.insert(digest, Arc::downgrade(&shared));
                shared
            }
        };
        Ok(Loaded {
            bytes: Bytes::from_owner(Holder(shared)),
            tag,
            mime,
            kind,
        })
    }

    /// Remember a served request so the stream shows its recent unique clients and
    /// per-client sessions. `bytes` is the response body length. Returns whether the
    /// request opened a new session.
    pub(super) fn record(
        &self,
        stream: &str,
        client: Option<IpAddr>,
        user_agent: Option<&str>,
        kind: Kind,
        bytes: u64,
    ) -> bool {
        let existing = self.stream_stats(stream);
        let entry = match existing {
            Some(entry) => entry,
            None => {
                let Ok(mut all) = self.stats.write() else {
                    return false;
                };
                all.entry(stream.to_owned())
                    .or_insert_with(|| Arc::new(Mutex::new(StreamStats::new(Instant::now()))))
                    .clone()
            }
        };
        // Hash before taking the lock.
        let key = client.map(|ip| (ip, session_key(ip, user_agent)));
        let Ok(mut entry) = entry.lock() else {
            return false;
        };
        let now = Instant::now();
        let playlist = kind == Kind::Playlist;
        if playlist {
            entry.playlist_requests += 1;
        } else {
            entry.segment_requests += 1;
        }
        let Some((ip, key)) = key else {
            return false;
        };
        if entry.clients.len() >= MAX_CLIENTS_PER_STREAM {
            entry
                .clients
                .retain(|_, seen| now.duration_since(*seen) < self.window);
        }
        if entry.clients.len() < MAX_CLIENTS_PER_STREAM || entry.clients.contains_key(&ip) {
            entry.clients.insert(ip, now);
        }
        if now.duration_since(entry.swept) >= self.session_timeout {
            let timeout = self.session_timeout;
            entry
                .sessions
                .retain(|_, s| now.duration_since(s.last) < timeout);
            entry.swept = now;
        }
        let mut started = false;
        if !entry.sessions.contains_key(&key) {
            started = true;
            if entry.sessions.len() >= MAX_SESSIONS_PER_STREAM {
                let timeout = self.session_timeout;
                entry
                    .sessions
                    .retain(|_, s| now.duration_since(s.last) < timeout);
                if entry.sessions.len() >= MAX_SESSIONS_PER_STREAM {
                    // Still full of live sessions: drop the least recently active 1/16
                    // at once so a flood does not rescan on every request.
                    let mut order: Vec<(Instant, u64)> =
                        entry.sessions.iter().map(|(k, s)| (s.last, *k)).collect();
                    let drop = MAX_SESSIONS_PER_STREAM / 16;
                    order.select_nth_unstable(drop);
                    for (_, evicted) in &order[..drop] {
                        entry.sessions.remove(evicted);
                    }
                }
            }
            entry.sessions.insert(
                key,
                Session {
                    ip,
                    user_agent: user_agent.map(|ua| truncated(ua).into()),
                    first: now,
                    last: now,
                    playlist_requests: 0,
                    segment_requests: 0,
                    bytes: 0,
                },
            );
        }
        if let Some(session) = entry.sessions.get_mut(&key) {
            session.last = now;
            if playlist {
                session.playlist_requests += 1;
            } else {
                session.segment_requests += 1;
            }
            session.bytes = session.bytes.saturating_add(bytes);
        }
        started
    }

    /// Sessions active across every stream, for the server-wide listener count.
    pub(crate) fn active_session_total(&self) -> usize {
        let Ok(all) = self.stats.read() else {
            return 0;
        };
        let now = Instant::now();
        all.values()
            .filter_map(|entry| entry.lock().ok())
            .map(|e| {
                e.sessions
                    .values()
                    .filter(|s| now.duration_since(s.last) < self.session_timeout)
                    .count()
            })
            .sum()
    }

    /// Sessions of `stream` active within the session timeout, most recent first.
    pub(crate) fn sessions(&self, stream: &str) -> Vec<SessionInfo> {
        let Some(entry) = self.stream_stats(stream) else {
            return Vec::new();
        };
        let Ok(entry) = entry.lock() else {
            return Vec::new();
        };
        let now = Instant::now();
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let at = |instant: Instant| unix.saturating_sub(now.duration_since(instant).as_secs());
        let mut items: Vec<_> = entry
            .sessions
            .iter()
            .filter(|(_, s)| now.duration_since(s.last) < self.session_timeout)
            .map(|(key, s)| SessionInfo {
                id: format!("{key:016x}"),
                ip: s.ip,
                user_agent: s.user_agent.as_deref().map(str::to_owned),
                country: None,
                first_seen: at(s.first),
                last_seen: at(s.last),
                duration_seconds: s.last.duration_since(s.first).as_secs(),
                playlist_requests: s.playlist_requests,
                segment_requests: s.segment_requests,
                bytes_served: s.bytes,
            })
            .collect();
        items.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then_with(|| a.id.cmp(&b.id)));
        items
    }

    pub(crate) fn streams(&self) -> Vec<DirectoryStreamInfo> {
        let Ok(root) = std::fs::canonicalize(&self.root) else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| component_ok(name) && super::types::identifier(name))
            .collect();
        names.sort();
        names
            .into_iter()
            .filter_map(|name| self.stream(&root, &name))
            .collect()
    }

    pub(crate) fn stream_by_name(&self, name: &str) -> Option<DirectoryStreamInfo> {
        if !component_ok(name) || !super::types::identifier(name) {
            return None;
        }
        let root = std::fs::canonicalize(&self.root).ok()?;
        self.stream(&root, name)
    }

    fn stream(&self, root: &Path, name: &str) -> Option<DirectoryStreamInfo> {
        let path = std::fs::canonicalize(root.join(name)).ok()?;
        if !path.starts_with(root) || path == root || !path.is_dir() {
            return None;
        }
        let (mut playlists, mut bytes) = (0, 0);
        scan(&path, 1, &mut playlists, &mut bytes);
        let now = Instant::now();
        let stats = self.stream_stats(name);
        let entry = stats.as_ref().and_then(|e| e.lock().ok());
        let entry = entry.as_deref();
        Some(DirectoryStreamInfo {
            name: name.to_owned(),
            source: "directory",
            state: if playlists > 0 { "active" } else { "empty" },
            playlist_count: playlists,
            retained_bytes: bytes,
            active_listeners: entry.map_or(0, |e| {
                e.clients
                    .values()
                    .filter(|seen| now.duration_since(**seen) < self.window)
                    .count()
            }),
            listener_window_seconds: self.window.as_secs(),
            active_sessions: entry.map_or(0, |e| {
                e.sessions
                    .values()
                    .filter(|s| now.duration_since(s.last) < self.session_timeout)
                    .count()
            }),
            session_timeout_seconds: self.session_timeout.as_secs(),
            playlist_requests: entry.map_or(0, |e| e.playlist_requests),
            segment_requests: entry.map_or(0, |e| e.segment_requests),
        })
    }
}

fn scan(dir: &Path, depth: usize, playlists: &mut usize, bytes: &mut u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !component_ok(&name) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth < MAX_DEPTH {
                scan(&entry.path(), depth + 1, playlists, bytes);
            }
        } else if kind.is_file()
            && let Some((_, class)) = content(&name)
        {
            if class == Kind::Playlist {
                *playlists += 1;
            }
            *bytes += entry.metadata().map_or(0, |m| m.len());
        }
    }
}

/// Resolve and read one file. Every failure is reported as not found.
fn read(root: &Path, stream: &str, rel: &[String]) -> Result<Contents, Error> {
    let root = std::fs::canonicalize(root).map_err(|_| Error::NotFound)?;
    let stream_root = std::fs::canonicalize(root.join(stream)).map_err(|_| Error::NotFound)?;
    if !stream_root.starts_with(&root) || stream_root == root {
        return Err(Error::NotFound);
    }
    let mut path = stream_root.clone();
    path.extend(rel);
    let resolved = std::fs::canonicalize(&path).map_err(|_| Error::NotFound)?;
    // A symlink may point elsewhere inside the stream, never outside it, and never at a
    // dotfile or a file with a disallowed extension.
    let relative = resolved
        .strip_prefix(&stream_root)
        .map_err(|_| Error::NotFound)?;
    let names: Vec<&str> = relative
        .components()
        .map(|c| c.as_os_str().to_str().unwrap_or(""))
        .collect();
    if !path_ok(&names) {
        return Err(Error::NotFound);
    }
    let (mime, kind) = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(content)
        .ok_or(Error::NotFound)?;
    // Stat before opening so a FIFO or device can never block the reader.
    if !std::fs::metadata(&resolved).is_ok_and(|m| m.is_file()) {
        return Err(Error::NotFound);
    }
    for attempt in 0..3 {
        let file = File::open(&resolved).map_err(|_| Error::NotFound)?;
        let before = file.metadata().map_err(|_| Error::NotFound)?;
        if !before.is_file() || before.len() > MAX_FILE_BYTES {
            return Err(Error::NotFound);
        }
        let mut bytes = Vec::with_capacity(before.len() as usize);
        (&file)
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::NotFound)?;
        let after = file.metadata().map_err(|_| Error::NotFound)?;
        // A file rewritten in place while we read (not an atomic replace) is retried
        // rather than served torn; an empty playlist is a write in progress.
        let stable = bytes.len() as u64 == before.len()
            && after.len() == before.len()
            && after.modified().ok() == before.modified().ok()
            && !(kind == Kind::Playlist && bytes.is_empty());
        if stable {
            return Ok(Contents {
                digest: Sha256::digest(&bytes).into(),
                bytes,
                mime,
                kind,
            });
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Err(Error::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(timeout_secs: u64) -> Directory {
        with_budget(timeout_secs, 1024 * 1024)
    }
    fn with_budget(timeout_secs: u64, budget: usize) -> Directory {
        Directory::new(
            PathBuf::from("."),
            60,
            timeout_secs,
            Budget::new(budget),
            Arc::new(Metrics::default()),
        )
    }

    #[test]
    fn responses_share_one_charged_copy_of_a_file() -> Result<(), Error> {
        let directory = with_budget(30, 3000);
        let share = |byte: u8| {
            let bytes = vec![byte; 1000];
            directory.share(Contents {
                digest: Sha256::digest(&bytes).into(),
                bytes,
                mime: "video/mp2t",
                kind: Kind::MediaSegment,
            })
        };
        let used = || {
            directory
                .budget
                .used
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        let first: Vec<_> = (0..100).map(|_| share(1)).collect::<Result<_, _>>()?;
        assert_eq!(used(), 1000 + FILE_OVERHEAD);
        assert!(
            first
                .iter()
                .all(|l| l.bytes.as_ptr() == first[0].bytes.as_ptr())
        );
        let second = share(2)?;
        assert_ne!(second.tag, first[0].tag);
        assert_eq!(second.bytes.as_ref(), [2; 1000]);
        // A third different file does not fit until a copy is released.
        assert!(matches!(share(3), Err(Error::CapacityExhausted)));
        drop(first);
        assert_eq!(used(), 1000 + FILE_OVERHEAD);
        for byte in 3..=200 {
            share(byte)?;
        }
        drop(second);
        assert_eq!(used(), 0);
        assert!(directory.files.lock().is_ok_and(|files| files.len() < 32));
        Ok(())
    }

    #[test]
    fn sessions_are_keyed_by_address_and_user_agent_and_count_traffic()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = directory(30);
        let a: IpAddr = [203, 0, 113, 1].into();
        let b: IpAddr = [203, 0, 113, 2].into();
        directory.record("s", Some(a), Some("player/1"), Kind::Playlist, 100);
        directory.record("s", Some(a), Some("player/1"), Kind::MediaSegment, 900);
        directory.record("s", Some(a), Some("other/2"), Kind::Playlist, 10);
        directory.record("s", Some(b), None, Kind::Initialization, 5);
        directory.record("s", None, Some("anon"), Kind::Playlist, 1);
        let sessions = directory.sessions("s");
        assert_eq!(sessions.len(), 3);
        let main = sessions
            .iter()
            .find(|s| s.ip == a && s.user_agent.as_deref() == Some("player/1"))
            .ok_or("session")?;
        assert_eq!(main.id.len(), 16);
        assert_eq!(main.playlist_requests, 1);
        assert_eq!(main.segment_requests, 1);
        assert_eq!(main.bytes_served, 1000);
        assert_eq!(main.first_seen, main.last_seen);
        assert_eq!(main.duration_seconds, 0);
        assert_eq!(
            session_key(a, Some("player/1")),
            session_key(a, Some("player/1"))
        );
        assert_ne!(session_key(a, Some("player/1")), session_key(a, None));
        assert!(directory.sessions("missing").is_empty());
        Ok(())
    }

    #[test]
    fn stale_sessions_expire() {
        let directory = directory(1);
        let ip: IpAddr = [203, 0, 113, 1].into();
        directory.record("s", Some(ip), None, Kind::Playlist, 1);
        assert_eq!(directory.sessions("s").len(), 1);
        std::thread::sleep(Duration::from_millis(1100));
        assert!(directory.sessions("s").is_empty());
        directory.record("s", Some(ip), None, Kind::Playlist, 1);
        assert_eq!(directory.sessions("s").len(), 1);
    }

    #[test]
    fn sessions_are_bounded_and_evict_the_oldest() {
        let directory = directory(3600);
        let address = |n: u32| IpAddr::from(n.to_be_bytes());
        for n in 0..MAX_SESSIONS_PER_STREAM as u32 + 50 {
            directory.record("s", Some(address(n)), None, Kind::Playlist, 1);
        }
        let sessions = directory.sessions("s");
        assert!(sessions.len() <= MAX_SESSIONS_PER_STREAM);
        assert!(sessions.len() > MAX_SESSIONS_PER_STREAM / 2);
        let newest = address(MAX_SESSIONS_PER_STREAM as u32 + 49);
        assert!(sessions.iter().any(|s| s.ip == newest));
        assert!(!sessions.iter().any(|s| s.ip == address(0)));
    }

    #[test]
    fn user_agents_are_truncated_on_a_character_boundary() {
        let long = "é".repeat(MAX_USER_AGENT_BYTES);
        assert!(truncated(&long).len() <= MAX_USER_AGENT_BYTES);
        assert!(long.starts_with(truncated(&long)));
    }

    #[test]
    fn only_hls_extensions_have_a_content_type() {
        for (name, mime) in [
            ("a.m3u8", PLAYLIST_MIME),
            ("A.TS", "video/mp2t"),
            ("a.m4s", "audio/mp4"),
            ("init.mp4", "audio/mp4"),
            ("a.aac", "audio/aac"),
            ("a.mp3", "audio/mpeg"),
        ] {
            assert_eq!(content(name).map(|c| c.0), Some(mime), "{name}");
        }
        for name in [
            "a.json",
            "a.txt",
            "a",
            "a.m3u8.bak",
            ".state_x.json",
            "a.m3u",
        ] {
            assert!(content(name).is_none(), "{name}");
        }
    }

    #[test]
    fn path_checks_reject_traversal_dotfiles_and_depth() {
        assert!(path_ok(&["a.m3u8"]));
        assert!(path_ok(&["v1", "seg_1.ts"]));
        for bad in [
            vec![],
            vec![".."],
            vec![".", "a.ts"],
            vec![".hidden.m3u8"],
            vec!["x", ".state_a.json"],
            vec![""],
            vec!["a\\b.ts"],
            vec!["a/b.ts"],
            vec!["a.ts\0"],
            vec!["a.txt"],
            vec!["a", "b", "c", "d", "e.ts"],
        ] {
            assert!(!path_ok(&bad), "{bad:?}");
        }
    }

    #[test]
    fn reads_are_confined_to_regular_files_below_the_stream()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let base =
            std::env::temp_dir().join(format!("quikcast-dir-unit-{}", u64::from_le_bytes(id)));
        std::fs::create_dir_all(base.join("root/s/dir.m3u8"))?;
        std::fs::write(base.join("root/s/a.ts"), b"abc")?;
        std::fs::write(base.join("root/top.m3u8"), b"#EXTM3U\n")?;
        std::fs::write(base.join("root/s/empty.m3u8"), b"")?;
        let root = base.join("root");
        let rel = |parts: &[&str]| parts.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        let loaded = read(&root, "s", &rel(&["a.ts"]))?;
        assert_eq!(&loaded.bytes[..], b"abc");
        assert_eq!(loaded.kind, Kind::MediaSegment);
        // A directory named like a playlist, an empty playlist and a file of another
        // stream's parent are all just missing.
        for parts in [&["dir.m3u8"][..], &["empty.m3u8"], &["..", "top.m3u8"]] {
            assert!(matches!(
                read(&root, "s", &rel(parts)),
                Err(Error::NotFound)
            ));
        }
        assert!(matches!(
            read(&root, "..", &rel(&["top.m3u8"])),
            Err(Error::NotFound)
        ));
        let _ = std::fs::remove_dir_all(&base);
        Ok(())
    }
}
