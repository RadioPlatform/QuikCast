//! HLS served from a directory written by an external muxer (for example Liquidsoap
//! `output.file.hls`). Each subdirectory of the root is one stream.
//!
//! Every request opens the file afresh and reads from that one descriptor, so an
//! atomic replace (write temp file, rename over the playlist) can never produce a
//! mix of old and new bytes. Only regular files with an HLS extension that resolve
//! inside the stream's own directory are served; dotfiles are never served.

use super::format::Kind;
use crate::error::Error;
use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Largest file served from a directory.
pub(super) const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Deepest path below a stream directory.
const MAX_DEPTH: usize = 4;
const MAX_CONCURRENT_READS: usize = 16;
const MAX_CLIENTS_PER_STREAM: usize = 65_536;
const PLAYLIST_MIME: &str = "application/vnd.apple.mpegurl";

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

#[derive(Default)]
struct StreamStats {
    clients: HashMap<IpAddr, Instant>,
    playlist_requests: u64,
    segment_requests: u64,
}

pub(super) struct Directory {
    root: PathBuf,
    window: Duration,
    reads: Arc<tokio::sync::Semaphore>,
    stats: Mutex<HashMap<String, StreamStats>>,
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
    pub playlist_requests: u64,
    pub segment_requests: u64,
}

impl Directory {
    pub(super) fn new(root: PathBuf, window_secs: u64) -> Self {
        Self {
            root,
            window: Duration::from_secs(window_secs),
            reads: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_READS)),
            stats: Mutex::new(HashMap::new()),
        }
    }

    pub(super) async fn load(&self, stream: &str, rel: &[&str]) -> Result<Loaded, Error> {
        if !path_ok(rel) {
            return Err(Error::NotFound);
        }
        let _permit = self
            .reads
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::StateUnavailable)?;
        let root = self.root.clone();
        let stream = stream.to_owned();
        let rel: Vec<String> = rel.iter().map(|part| (*part).to_owned()).collect();
        tokio::task::spawn_blocking(move || {
            let result = read(&root, &stream, &rel);
            // The documented master name falls back to the muxer's own `<stream>.m3u8`.
            if matches!(result, Err(Error::NotFound)) && rel == ["master.m3u8"] {
                return read(&root, &stream, &[format!("{stream}.m3u8")]);
            }
            result
        })
        .await
        .map_err(|_| Error::StateUnavailable)?
    }

    /// Remember a served request so the stream shows its recent unique clients.
    pub(super) fn record(&self, stream: &str, client: Option<IpAddr>, kind: Kind) {
        let Ok(mut stats) = self.stats.lock() else {
            return;
        };
        let now = Instant::now();
        let entry = stats.entry(stream.to_owned()).or_default();
        match kind {
            Kind::Playlist => entry.playlist_requests += 1,
            Kind::MediaSegment | Kind::Initialization => entry.segment_requests += 1,
        }
        if let Some(ip) = client {
            if entry.clients.len() >= MAX_CLIENTS_PER_STREAM {
                entry
                    .clients
                    .retain(|_, seen| now.duration_since(*seen) < self.window);
            }
            if entry.clients.len() < MAX_CLIENTS_PER_STREAM || entry.clients.contains_key(&ip) {
                entry.clients.insert(ip, now);
            }
        }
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
        let stats = self.stats.lock().ok()?;
        let entry = stats.get(name);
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
fn read(root: &Path, stream: &str, rel: &[String]) -> Result<Loaded, Error> {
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
            let digest = Sha256::digest(&bytes);
            let tag = format!(
                "\"d-{:x}\"",
                u128::from_be_bytes(digest[..16].try_into().map_err(|_| Error::NotFound)?)
            );
            return Ok(Loaded {
                bytes: Bytes::from(bytes),
                tag,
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
