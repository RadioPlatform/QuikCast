use quikcast::{
    config::{Config, ManagementConfig},
    hls::HlsConfig,
    server::Server,
};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const TOKEN: &str = "hls-directory-management-token-0123456789";
const PLAYLIST: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:2.0,\nradio_0.ts\n";
const SEGMENT: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let path = std::env::temp_dir().join(format!(
            "quikcast-hls-dir-{}-{}",
            std::process::id(),
            u64::from_le_bytes(id)
        ));
        std::fs::create_dir_all(path.join("hls/radio"))?;
        std::fs::create_dir_all(path.join("outside"))?;
        Ok(Self(path))
    }
    fn root(&self) -> PathBuf {
        self.0.join("hls")
    }
    fn put(&self, relative: &str, bytes: &[u8]) -> Result {
        let path = self.root().join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)?;
        Ok(())
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
}
impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|line| {
            line.strip_prefix(&format!("{name}:"))
                .map(|value| value.trim())
        })
    }
    fn json(&self) -> Result<serde_json::Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}
async fn request(addr: SocketAddr, method: &str, path: &str, headers: &str) -> Result<Reply> {
    let mut socket = TcpStream::connect(addr).await?;
    socket
        .write_all(format!("{method} {path} HTTP/1.0\r\n{headers}\r\n").as_bytes())
        .await?;
    let mut raw = Vec::new();
    timeout(Duration::from_secs(3), socket.read_to_end(&mut raw)).await??;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no header terminator")?;
    let head = String::from_utf8(raw[..split].to_vec())?.to_lowercase();
    let status = head.split_whitespace().nth(1).ok_or("status")?.parse()?;
    Ok(Reply {
        status,
        headers: head,
        body: raw[split + 4..].to_vec(),
    })
}

struct Harness {
    public: SocketAddr,
    admin: SocketAddr,
    shutdown: CancellationToken,
    task: Option<tokio::task::JoinHandle<std::result::Result<(), quikcast::error::Error>>>,
}
impl Harness {
    async fn start(config: Config) -> Result<Self> {
        let bound = Server::new(config)?.bind().await?;
        Ok(Self {
            public: bound.address()?,
            admin: bound.admin_address()?,
            shutdown: bound.shutdown_token(),
            task: Some(tokio::spawn(bound.run())),
        })
    }
    async fn get(&self, path: &str, headers: &str) -> Result<Reply> {
        request(self.public, "GET", path, headers).await
    }
    async fn api(&self, path: &str) -> Result<Reply> {
        request(
            self.admin,
            "GET",
            path,
            &format!("Authorization: Bearer {TOKEN}\r\n"),
        )
        .await
    }
    async fn stop(mut self) -> Result {
        self.shutdown.cancel();
        timeout(Duration::from_secs(3), self.task.take().ok_or("task")?).await???;
        Ok(())
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
fn config(root: &Path) -> Config {
    let mut config = Config {
        listen: ([127, 0, 0, 1], 0).into(),
        admin_listen: ([127, 0, 0, 1], 0).into(),
        management: Some(ManagementConfig {
            token: Some(TOKEN.into()),
            token_file: None,
            ..Default::default()
        }),
        hls: Some(HlsConfig {
            directory: Some(root.to_owned()),
            cors_origin: Some("https://player.example".into()),
            ..HlsConfig::default()
        }),
        ..Config::default()
    };
    config.limits.max_connections = 64;
    config.limits.max_handshakes = 16;
    config.limits.max_listeners = 32;
    config.limits.listeners_per_mount = 32;
    config
}
fn populated() -> Result<Scratch> {
    let scratch = Scratch::new()?;
    scratch.put("radio/radio.m3u8", PLAYLIST.as_bytes())?;
    scratch.put("radio/radio_0.ts", SEGMENT)?;
    scratch.put("radio/radio_1.m4s", SEGMENT)?;
    scratch.put("radio/init.mp4", SEGMENT)?;
    scratch.put("radio/.state_radio.json", b"{\"secret\":true}")?;
    scratch.put("radio/.hidden.m3u8", PLAYLIST.as_bytes())?;
    scratch.put("radio/notes.txt", b"nope")?;
    scratch.put("radio/state.json", b"{}")?;
    scratch.put("radio/sub/variant.m3u8", PLAYLIST.as_bytes())?;
    std::fs::write(scratch.0.join("outside/secret.m3u8"), b"#EXTM3U\nsecret\n")?;
    std::fs::write(scratch.0.join("outside/secret.ts"), b"secret")?;
    Ok(scratch)
}

#[tokio::test]
async fn serves_playlists_and_segments_with_headers() -> Result {
    let scratch = populated()?;
    let server = Harness::start(config(&scratch.root())).await?;

    // The documented `master.m3u8` name maps to the muxer's own `<stream>.m3u8`.
    for path in ["/hls/radio/master.m3u8", "/hls/radio/radio.m3u8"] {
        let reply = server.get(path, "").await?;
        assert_eq!(reply.status, 200, "{path}");
        assert_eq!(reply.body, PLAYLIST.as_bytes());
        assert_eq!(
            reply.header("content-type"),
            Some("application/vnd.apple.mpegurl")
        );
        assert_eq!(reply.header("cache-control"), Some("no-cache"));
        assert_eq!(
            reply.header("access-control-allow-origin"),
            Some("https://player.example")
        );
        assert!(reply.header("etag").is_some());
        assert!(reply.header("accept-ranges").is_none());
    }
    let nested = server.get("/hls/radio/sub/variant.m3u8", "").await?;
    assert_eq!(nested.status, 200);

    let ts = server.get("/hls/radio/radio_0.ts", "").await?;
    assert_eq!((ts.status, ts.body.as_slice()), (200, SEGMENT));
    assert_eq!(ts.header("content-type"), Some("video/mp2t"));
    assert_eq!(ts.header("accept-ranges"), Some("bytes"));
    let cache = ts.header("cache-control").ok_or("cache-control")?;
    assert!(cache.starts_with("public, max-age="), "{cache}");
    assert!(!cache.contains("immutable"));

    let m4s = server.get("/hls/radio/radio_1.m4s", "").await?;
    assert_eq!(m4s.header("content-type"), Some("audio/mp4"));
    let init = server.get("/hls/radio/init.mp4", "").await?;
    assert_eq!(init.header("content-type"), Some("audio/mp4"));

    let head = request(server.public, "HEAD", "/hls/radio/radio_0.ts", "").await?;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(
        head.header("content-length"),
        Some(SEGMENT.len().to_string().as_str())
    );

    // Conditional requests.
    let tag = ts.header("etag").ok_or("etag")?.to_owned();
    let not_modified = server
        .get(
            "/hls/radio/radio_0.ts",
            &format!("If-None-Match: {tag}\r\n"),
        )
        .await?;
    assert_eq!(not_modified.status, 304);

    // Missing files and streams are a clean 404.
    for path in [
        "/hls/radio/missing.ts",
        "/hls/nope/master.m3u8",
        "/hls/radio/sub",
    ] {
        assert_eq!(server.get(path, "").await?.status, 404, "{path}");
    }
    assert!(matches!(
        server.get("/hls/radio/", "").await?.status,
        400 | 404
    ));
    let options = request(server.public, "OPTIONS", "/hls/radio/radio_0.ts", "").await?;
    assert_eq!(options.status, 204);
    let post = request(server.public, "POST", "/hls/radio/radio_0.ts", "").await?;
    assert_eq!(post.status, 405);
    server.stop().await
}

#[tokio::test]
async fn range_requests_on_segments_only() -> Result {
    let scratch = populated()?;
    let server = Harness::start(config(&scratch.root())).await?;
    let partial = server
        .get("/hls/radio/radio_0.ts", "Range: bytes=2-5\r\n")
        .await?;
    assert_eq!(partial.status, 206);
    assert_eq!(partial.body, &SEGMENT[2..6]);
    assert_eq!(
        partial.header("content-range"),
        Some(format!("bytes 2-5/{}", SEGMENT.len()).as_str())
    );
    let suffix = server
        .get("/hls/radio/radio_0.ts", "Range: bytes=-4\r\n")
        .await?;
    assert_eq!(suffix.status, 206);
    assert_eq!(suffix.body, &SEGMENT[SEGMENT.len() - 4..]);
    let bad = server
        .get("/hls/radio/radio_0.ts", "Range: bytes=999-\r\n")
        .await?;
    assert_eq!(bad.status, 416);
    let playlist = server
        .get("/hls/radio/radio.m3u8", "Range: bytes=0-3\r\n")
        .await?;
    assert_eq!(playlist.status, 200);
    assert_eq!(playlist.body, PLAYLIST.as_bytes());
    server.stop().await
}

#[tokio::test]
async fn traversal_dotfiles_and_foreign_extensions_are_refused() -> Result {
    let scratch = populated()?;
    let server = Harness::start(config(&scratch.root())).await?;
    for path in [
        "/hls/radio/.state_radio.json",
        "/hls/radio/.hidden.m3u8",
        "/hls/radio/%2estate_radio.json",
        "/hls/radio/notes.txt",
        "/hls/radio/state.json",
        "/hls/radio/../../outside/secret.m3u8",
        "/hls/radio/..%2f..%2foutside%2fsecret.m3u8",
        "/hls/radio/%2e%2e/%2e%2e/outside/secret.m3u8",
        "/hls/radio/..%5c..%5coutside%5csecret.m3u8",
        "/hls/../outside/secret.m3u8",
        "/hls/%2e%2e/outside/secret.m3u8",
        "/hls/radio//radio.m3u8",
        "/hls/radio/radio.m3u8%00.txt",
        "/hls/radio/sub/../radio.m3u8",
        "/hls/radio/a/b/c/d/e/radio.m3u8",
    ] {
        let status = server.get(path, "").await?.status;
        assert!(
            matches!(status, 400 | 404),
            "{path} returned {status} instead of a refusal"
        );
    }
    server.stop().await
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_cannot_escape_the_stream_directory() -> Result {
    use std::os::unix::fs::symlink;
    let scratch = populated()?;
    let outside = scratch.0.join("outside");
    // A file symlink out of the stream, a directory symlink out of the stream and a
    // whole stream that is a symlink out of the root.
    symlink(
        outside.join("secret.m3u8"),
        scratch.root().join("radio/leak.m3u8"),
    )?;
    symlink(&outside, scratch.root().join("radio/leakdir"))?;
    symlink(&outside, scratch.root().join("escaped"))?;
    // A link to a dotfile inside the stream is also refused.
    symlink(
        scratch.root().join("radio/.hidden.m3u8"),
        scratch.root().join("radio/alias.m3u8"),
    )?;
    // A link to another allowed file inside the same stream is fine.
    symlink(
        scratch.root().join("radio/radio.m3u8"),
        scratch.root().join("radio/inside.m3u8"),
    )?;
    let server = Harness::start(config(&scratch.root())).await?;
    for path in [
        "/hls/radio/leak.m3u8",
        "/hls/radio/leakdir/secret.m3u8",
        "/hls/radio/leakdir/secret.ts",
        "/hls/escaped/secret.m3u8",
        "/hls/radio/alias.m3u8",
    ] {
        assert_eq!(server.get(path, "").await?.status, 404, "{path}");
    }
    let inside = server.get("/hls/radio/inside.m3u8", "").await?;
    assert_eq!(inside.status, 200);
    assert_eq!(inside.body, PLAYLIST.as_bytes());
    server.stop().await
}

#[tokio::test]
async fn atomic_replace_is_visible_on_the_next_request_without_torn_reads() -> Result {
    let scratch = populated()?;
    let server = Harness::start(config(&scratch.root())).await?;
    let first = server.get("/hls/radio/radio.m3u8", "").await?;
    let old_tag = first.header("etag").ok_or("etag")?.to_owned();
    let newer = PLAYLIST
        .replace("SEQUENCE:0", "SEQUENCE:1")
        .replace("radio_0", "radio_1");
    for round in 0..21 {
        let (body, other) = if round % 2 == 0 {
            (newer.as_str(), PLAYLIST)
        } else {
            (PLAYLIST, newer.as_str())
        };
        // Write-then-rename, exactly like a muxer replacing its playlist.
        let temp = scratch.root().join("radio/.radio.m3u8.tmp");
        std::fs::write(&temp, body)?;
        std::fs::rename(&temp, scratch.root().join("radio/radio.m3u8"))?;
        let reply = server.get("/hls/radio/radio.m3u8", "").await?;
        assert_eq!(reply.status, 200);
        assert_eq!(String::from_utf8(reply.body)?, body);
        assert_ne!(String::from_utf8_lossy(body.as_bytes()), other);
    }
    let changed = server.get("/hls/radio/radio.m3u8", "").await?;
    assert_ne!(changed.header("etag"), Some(old_tag.as_str()));
    // The old validator no longer matches the new playlist.
    let stale = server
        .get(
            "/hls/radio/radio.m3u8",
            &format!("If-None-Match: {old_tag}\r\n"),
        )
        .await?;
    assert_eq!(stale.status, 200);

    // A playlist deleted mid-flight is a 404, not an error.
    std::fs::remove_file(scratch.root().join("radio/radio.m3u8"))?;
    assert_eq!(server.get("/hls/radio/radio.m3u8", "").await?.status, 404);
    assert_eq!(server.get("/hls/radio/master.m3u8", "").await?.status, 404);
    server.stop().await
}

#[tokio::test]
async fn directory_streams_are_listed_with_listener_counts() -> Result {
    let scratch = populated()?;
    scratch.put("other/other.m3u8", PLAYLIST.as_bytes())?;
    std::fs::create_dir_all(scratch.root().join(".hidden-stream"))?;
    let server = Harness::start(config(&scratch.root())).await?;

    let before = server.api("/api/hls").await?.json()?;
    let names: Vec<_> = before
        .as_array()
        .ok_or("array")?
        .iter()
        .map(|s| s["name"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(names, ["other", "radio"]);
    assert_eq!(before[1]["source"], "directory");
    assert_eq!(before[1]["state"], "active");
    assert_eq!(before[1]["active_listeners"], 0);
    assert_eq!(before[1]["playlist_count"], 2);

    server.get("/hls/radio/master.m3u8", "").await?;
    server.get("/hls/radio/radio_0.ts", "").await?;
    // Failed requests and HEAD probes are not listeners.
    server.get("/hls/radio/missing.ts", "").await?;
    request(server.public, "HEAD", "/hls/other/other.m3u8", "").await?;

    let radio = server.api("/api/hls/radio").await?;
    assert_eq!(radio.status, 200);
    let radio = radio.json()?;
    assert_eq!(radio["active_listeners"], 1);
    assert_eq!(radio["playlist_requests"], 1);
    assert_eq!(radio["segment_requests"], 1);
    assert_eq!(radio["listener_window_seconds"], 60);
    assert_eq!(
        server.api("/api/hls/other").await?.json()?["active_listeners"],
        0
    );
    assert_eq!(server.api("/api/hls/absent").await?.status, 404);
    assert!(matches!(
        server.api("/api/hls/.hidden-stream").await?.status,
        400 | 404
    ));

    let metrics = request(server.admin, "GET", "/metrics", "").await?;
    let text = String::from_utf8(metrics.body)?;
    assert!(text.contains("hls_get_responses_total 3"), "{text}");
    assert!(!text.contains("hls_bytes_served_total 0\n"), "{text}");
    server.stop().await
}

#[tokio::test]
async fn listener_sessions_are_reported_per_client_with_forwarded_address_and_country() -> Result {
    let scratch = populated()?;
    let mut config = config(&scratch.root());
    config.trusted_proxies.ips = vec!["127.0.0.1".into()];
    let server = Harness::start(config).await?;
    assert_eq!(
        server.api("/api/hls/radio/listeners").await?.json()?,
        serde_json::json!([])
    );

    let forwarded = "X-Forwarded-For: 8.8.8.8\r\nUser-Agent: TestPlayer/1.0\r\n";
    server.get("/hls/radio/master.m3u8", forwarded).await?;
    server.get("/hls/radio/radio_0.ts", forwarded).await?;
    server.get("/hls/radio/radio_0.ts", forwarded).await?;
    // Failed requests and a different client without a proxy header.
    server.get("/hls/radio/missing.ts", forwarded).await?;
    server
        .get("/hls/radio/master.m3u8", "User-Agent: Direct/2\r\n")
        .await?;

    let reply = server.api("/api/hls/radio/listeners").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("application/json"));
    let sessions = reply.json()?;
    let sessions = sessions.as_array().ok_or("array")?;
    assert_eq!(sessions.len(), 2);
    let remote = sessions
        .iter()
        .find(|s| s["ip"] == "8.8.8.8")
        .ok_or("forwarded client")?;
    assert_eq!(remote["user_agent"], "TestPlayer/1.0");
    assert_eq!(remote["country"], "US");
    assert_eq!(remote["playlist_requests"], 1);
    assert_eq!(remote["segment_requests"], 2);
    assert_eq!(
        remote["bytes_served"],
        (PLAYLIST.len() + 2 * SEGMENT.len()) as u64
    );
    assert_eq!(remote["id"].as_str().ok_or("id")?.len(), 16);
    assert!(remote["first_seen"].as_u64().ok_or("first_seen")? > 1_600_000_000);
    assert!(remote["last_seen"].as_u64() >= remote["first_seen"].as_u64());
    assert!(remote["duration_seconds"].as_u64().ok_or("duration")? <= 2);
    let direct = sessions
        .iter()
        .find(|s| s["ip"] == "127.0.0.1")
        .ok_or("direct client")?;
    assert_eq!(direct["country"], serde_json::Value::Null);
    assert_ne!(direct["id"], remote["id"]);

    let info = server.api("/api/hls/radio").await?.json()?;
    assert_eq!(info["active_sessions"], 2);
    assert_eq!(info["session_timeout_seconds"], 30);
    assert_eq!(server.api("/api/hls/absent/listeners").await?.status, 404);
    assert_eq!(
        server.api("/api/hls/radio/listeners?x=1").await?.status,
        400
    );
    let denied = request(server.admin, "GET", "/api/hls/radio/listeners", "").await?;
    assert_eq!(denied.status, 401);
    server.stop().await
}

#[tokio::test]
async fn directory_only_config_disables_ingest_and_still_enforces_access() -> Result {
    let scratch = populated()?;
    let mut config = config(&scratch.root());
    config.access = Some(quikcast::config::AccessConfig {
        policy: quikcast::config::AccessPolicyConfig {
            ip_deny: vec!["127.0.0.1".into()],
            ..Default::default()
        },
        ..Default::default()
    });
    let server = Harness::start(config).await?;
    // Access control applies to directory-served HLS exactly as to ingested HLS.
    assert_eq!(server.get("/hls/radio/radio.m3u8", "").await?.status, 403);
    let ingest = request(
        server.admin,
        "PUT",
        "/internal/v1/hls/streams/radio",
        "Content-Length: 0\r\n",
    )
    .await?;
    assert_eq!(ingest.status, 404);
    server.stop().await
}

#[path = "support/signed.rs"]
mod signed;
#[tokio::test]
async fn signed_urls_protect_directory_streams_and_propagate_to_entries() -> Result {
    let scratch = populated()?;
    let key = signed::KeyFile::new()?;
    let mut config = config(&scratch.root());
    config
        .hls
        .as_mut()
        .ok_or("hls")?
        .listener_auth
        .insert("/hls/radio".into(), key.config());
    let server = Harness::start(config).await?;
    assert_eq!(server.get("/hls/radio/radio.m3u8", "").await?.status, 403);
    assert_eq!(server.get("/hls/other/x.m3u8", "").await?.status, 404);

    let query = signed::query(signed::KEY, "/hls/radio", signed::now()? + 50)?;
    let playlist = server
        .get(&format!("/hls/radio/master.m3u8?{query}"), "")
        .await?;
    assert_eq!(playlist.status, 200);
    assert_eq!(playlist.header("cache-control"), Some("private, no-store"));
    let text = String::from_utf8(playlist.body)?;
    assert!(text.contains(&format!("radio_0.ts?{query}")), "{text}");
    let segment = server
        .get(&format!("/hls/radio/radio_0.ts?{query}"), "")
        .await?;
    assert_eq!(segment.status, 200);
    server.stop().await
}

#[tokio::test]
async fn signed_urls_protect_directory_dash_manifests() -> Result {
    let scratch = populated()?;
    scratch.put(
        "radio/manifest.mpd",
        b"<MPD><Period><AdaptationSet><Representation id=\"0\"><SegmentTemplate initialization=\"init.mp4\" media=\"chunk-$Number$.m4s\"/></Representation></AdaptationSet></Period></MPD>",
    )?;
    scratch.put("radio/init.mp4", SEGMENT)?;
    scratch.put("radio/chunk-1.m4s", SEGMENT)?;
    scratch.put(
        "radio/single.mpd",
        b"<MPD><Period><Representation><BaseURL>one.mp4</BaseURL></Representation></Period></MPD>",
    )?;
    let key = signed::KeyFile::new()?;
    let mut config = config(&scratch.root());
    config
        .hls
        .as_mut()
        .ok_or("hls")?
        .listener_auth
        .insert("/hls/radio".into(), key.config());
    let server = Harness::start(config).await?;
    assert_eq!(server.get("/hls/radio/manifest.mpd", "").await?.status, 403);

    let query = signed::query(signed::KEY, "/hls/radio", signed::now()? + 50)?;
    let path = format!("/hls/radio/manifest.mpd?{query}");
    let manifest = server.get(&path, "").await?;
    assert_eq!(manifest.status, 200);
    assert_eq!(
        manifest.header("content-type"),
        Some("application/dash+xml")
    );
    assert_eq!(manifest.header("cache-control"), Some("private, no-store"));
    let tag = manifest.header("etag").ok_or("etag")?.to_owned();
    let text = String::from_utf8(manifest.body)?;
    let escaped = query.replace('&', "&amp;");
    for name in ["init.mp4", "chunk-$Number$.m4s"] {
        assert!(text.contains(&format!("\"{name}?{escaped}\"")), "{text}");
    }
    let unchanged = server
        .get(&path, &format!("If-None-Match: {tag}\r\n"))
        .await?;
    assert_eq!(unchanged.status, 304);
    for name in ["init.mp4", "chunk-1.m4s"] {
        let object = server
            .get(&format!("/hls/radio/{name}?{query}"), "")
            .await?;
        assert_eq!(object.status, 200, "{name}");
    }
    // A layout that cannot be signed is refused rather than served unsigned.
    let single = server
        .get(&format!("/hls/radio/single.mpd?{query}"), "")
        .await?;
    assert_eq!(single.status, 404);
    server.stop().await
}

#[tokio::test]
async fn ingested_streams_shadow_directories_and_keep_working() -> Result {
    let scratch = populated()?;
    let mut config = config(&scratch.root());
    config.hls.as_mut().ok_or("hls")?.secret =
        Some("hls-directory-producer-secret-0123456789".into());
    let server = Harness::start(config).await?;
    use base64::{Engine, engine::general_purpose::STANDARD};
    let auth = format!(
        "Authorization: Basic {}\r\nContent-Length: 0\r\n",
        STANDARD.encode("hls:hls-directory-producer-secret-0123456789")
    );
    let created = request(server.admin, "PUT", "/internal/v1/hls/streams/radio", &auth).await?;
    assert_eq!(created.status, 201);
    // The registered stream now owns the name: no master playlist yet, so 404
    // rather than a fall-through to the directory of the same name.
    assert_eq!(server.get("/hls/radio/master.m3u8", "").await?.status, 404);
    assert_eq!(server.get("/hls/radio/radio_0.ts", "").await?.status, 404);
    let listing = server.api("/api/hls").await?.json()?;
    assert_eq!(listing.as_array().ok_or("array")?.len(), 1);
    assert!(listing[0].get("source").is_none());
    server.stop().await
}

mod configuration {
    use super::*;

    fn load(root: &Path, text: &str) -> Result<Server> {
        let path = root.join("quikcast.toml");
        std::fs::write(&path, text)?;
        Ok(Server::from_path(&path)?)
    }
    fn error(root: &Path, text: &str) -> Result<String> {
        match load(root, text) {
            Ok(_) => Err("invalid configuration accepted".into()),
            Err(error) => {
                let mut message = error.to_string();
                let mut source = error.source();
                while let Some(cause) = source {
                    message.push_str(&format!(": {cause}"));
                    source = cause.source();
                }
                Ok(message)
            }
        }
    }

    #[test]
    fn directory_is_validated_and_relative_to_the_config_file() -> Result {
        let scratch = populated()?;
        let root = scratch.0.clone();
        // Relative to the configuration file, not the working directory.
        load(&root, "[hls]\ndirectory = \"hls\"\n")?;
        // Absolute works too and needs no ingest secret.
        load(
            &root,
            &format!(
                "[hls]\ndirectory = {:?}\n",
                scratch.root().to_string_lossy()
            ),
        )?;
        // Ingest alongside a directory keeps its secret rules.
        load(
            &root,
            "[hls]\ndirectory = \"hls\"\nsecret = \"hls-directory-producer-secret-0123456789\"\n",
        )?;
        Ok(())
    }

    #[test]
    fn bad_directory_settings_are_rejected() -> Result {
        let scratch = populated()?;
        let root = scratch.0.clone();
        let missing = error(&root, "[hls]\ndirectory = \"absent\"\n")?;
        assert!(
            missing.contains("directory") && missing.contains("absent"),
            "{missing}"
        );
        std::fs::write(root.join("afile"), b"x")?;
        let file = error(&root, "[hls]\ndirectory = \"afile\"\n")?;
        assert!(file.contains("not an existing directory"), "{file}");
        let window = error(
            &root,
            "[hls]\ndirectory = \"hls\"\ndirectory_listener_window_secs = 1\n",
        )?;
        assert!(
            window.contains("directory_listener_window_secs"),
            "{window}"
        );
        let timeout = error(
            &root,
            "[hls]\ndirectory = \"hls\"\ndirectory_session_timeout_secs = 4\n",
        )?;
        assert!(
            timeout.contains("directory_session_timeout_secs"),
            "{timeout}"
        );
        let both = error(
            &root,
            "[hls]\ndirectory = \"hls\"\nsecret = \"hls-directory-producer-secret-0123456789\"\nsecret_file = \"x\"\n",
        )?;
        assert!(both.contains("at most one"), "{both}");
        // Without a directory the ingest secret stays mandatory.
        let none = error(&root, "[hls]\n")?;
        assert!(none.contains("secret"), "{none}");
        let unknown = error(&root, "[hls]\ndirectry = \"hls\"\n")?;
        assert!(unknown.contains("directry"), "{unknown}");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_directory_is_rejected() -> Result {
        use std::os::unix::fs::PermissionsExt;
        let scratch = populated()?;
        let locked = scratch.root().join("locked");
        std::fs::create_dir_all(&locked)?;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))?;
        let unreadable = std::fs::read_dir(&locked).is_err();
        let result = error(&scratch.0, "[hls]\ndirectory = \"hls/locked\"\n");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))?;
        // Running as root can read anything; only assert when the OS enforces it.
        if unreadable {
            assert!(result?.contains("not readable"));
        }
        Ok(())
    }
}
