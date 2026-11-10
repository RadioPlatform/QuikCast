use base64::{Engine, engine::general_purpose::STANDARD};
use quikcast::{
    config::{Config, ManagementConfig},
    hls::HlsConfig,
    server::{ReloadHandle, Server},
};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SECRET: &str = "hls-audio-producer-secret-0123456789";
const TOKEN: &str = "hls-audio-management-token-0123456789";
const TS: &[u8] = include_bytes!("../fixtures/hls/tone-0.ts");
const AAC: &[u8] = include_bytes!("../fixtures/hls-audio/packed-aac-0.aac");
const MP3: &[u8] = include_bytes!("../fixtures/hls-audio/packed-mp3-0.mp3");
const AAC_INIT: &[u8] = include_bytes!("../fixtures/hls-audio/aac-init.mp4");
const FLAC_INIT: &[u8] = include_bytes!("../fixtures/hls-audio/flac-init.mp4");
const AAC_MEDIA: &[u8] = include_bytes!("../fixtures/hls-audio/aac-0.m4s");
const FLAC_MEDIA: &[u8] = include_bytes!("../fixtures/hls-audio/flac-0.m4s");
struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
}
impl Reply {
    fn json(&self) -> Result<serde_json::Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
    fn generation(&self) -> Result<u64> {
        assert_eq!(self.status, 201, "{}", String::from_utf8_lossy(&self.body));
        Ok(self.json()?["generation"]
            .as_str()
            .ok_or("generation")?
            .parse()?)
    }
}
async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &str,
    body: &[u8],
) -> Result<Reply> {
    let mut socket = TcpStream::connect(addr).await?;
    let mut data = format!(
        "{method} {path} HTTP/1.0\r\nContent-Length: {}\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    data.extend_from_slice(body);
    socket.write_all(&data).await?;
    let mut raw = Vec::new();
    timeout(Duration::from_secs(3), async {
        while !raw.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            socket.read_exact(&mut b).await?;
            raw.push(b[0]);
            if raw.len() > 16384 {
                return Err(std::io::Error::other("large header"));
            }
        }
        Ok::<_, std::io::Error>(())
    })
    .await??;
    let headers = String::from_utf8(raw)?.to_lowercase();
    let status = headers.split_whitespace().nth(1).ok_or("status")?.parse()?;
    let length = if method == "HEAD" {
        0
    } else {
        headers
            .lines()
            .find_map(|line| {
                line.strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse::<usize>().ok())
            })
            .unwrap_or(0)
    };
    if length > 256 * 1024 {
        return Err("large body".into());
    }
    let mut body = vec![0; length];
    timeout(Duration::from_secs(3), socket.read_exact(&mut body)).await??;
    Ok(Reply {
        status,
        headers,
        body,
    })
}

struct Harness {
    public: SocketAddr,
    admin: SocketAddr,
    shutdown: CancellationToken,
    task: Option<tokio::task::JoinHandle<std::result::Result<(), quikcast::error::Error>>>,
    reload: ReloadHandle,
}
impl Harness {
    async fn start(config: Config) -> Result<Self> {
        Self::bound(Server::new(config)?).await
    }
    async fn bound(server: Server) -> Result<Self> {
        let bound = server.bind().await?;
        Ok(Self {
            public: bound.address()?,
            admin: bound.admin_address()?,
            shutdown: bound.shutdown_token(),
            reload: bound.reload_handle(),
            task: Some(tokio::spawn(bound.run())),
        })
    }
    async fn stop(mut self) -> Result {
        self.shutdown.cancel();
        timeout(Duration::from_secs(3), self.task.take().ok_or("task")?).await???;
        Ok(())
    }
    #[allow(clippy::too_many_arguments)] // Explicit typed wire fields make producer cases reviewable.
    async fn produce(
        &self,
        method: &str,
        path: &str,
        g: Option<u64>,
        r: Option<u64>,
        mime: &str,
        extra: &str,
        bytes: &[u8],
    ) -> Result<Reply> {
        let headers = format!(
            "Authorization: Basic {}\r\nContent-Type: {mime}\r\n{}{}{extra}",
            STANDARD.encode(format!("hls:{SECRET}")),
            g.map_or(String::new(), |g| format!("X-Hls-Generation: {g}\r\n")),
            r.map_or(String::new(), |r| format!(
                "X-Hls-Rendition-Generation: {r}\r\n"
            ))
        );
        request(self.admin, method, path, &headers, bytes).await
    }
    async fn inspect(&self, path: &str) -> Result<serde_json::Value> {
        let reply = request(
            self.admin,
            "GET",
            path,
            &format!("Authorization: Bearer {TOKEN}\r\n"),
            &[],
        )
        .await?;
        assert_eq!(reply.status, 200);
        reply.json()
    }
    async fn rendition(
        &self,
        name: &str,
        format: Option<&str>,
        codecs: &str,
    ) -> Result<(String, u64, u64)> {
        let base = format!("/internal/v1/hls/streams/{name}");
        let g = self
            .produce("PUT", &base, None, None, "application/json", "", &[])
            .await?
            .generation()?;
        let input = serde_json::json!({"target_duration":3,"window_segments":3,"bandwidth":96000,"codecs":codecs});
        let mut input = input;
        if let Some(format) = format {
            input["format"] = format.into();
        }
        let path = format!("{base}/renditions/audio");
        let r = self
            .produce(
                "PUT",
                &path,
                Some(g),
                None,
                "application/json",
                "",
                &serde_json::to_vec(&input)?,
            )
            .await?
            .generation()?;
        Ok((path, g, r))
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
fn config() -> Config {
    let mut config = Config {
        listen: ([127, 0, 0, 1], 0).into(),
        admin_listen: ([127, 0, 0, 1], 0).into(),
        management: Some(ManagementConfig {
            token: Some(TOKEN.into()),
            token_file: None,
            ..Default::default()
        }),
        hls: Some(HlsConfig {
            secret: Some(SECRET.into()),
            cors_origin: Some("https://player.example".into()),
            max_segment_bytes: 65536,
            max_segments: 32,
            rendition_budget: 8 * 1024 * 1024,
            allocation_budget: 32 * 1024 * 1024,
            ..HlsConfig::default()
        }),
        ..Config::default()
    };
    config.limits.max_connections = 64;
    config.limits.max_handshakes = 16;
    config.limits.max_listeners = 32;
    config.limits.listeners_per_mount = 32;
    config.limits.shutdown_timeout_ms = 1000;
    config
}
async fn verify_http_object(server: &Harness, path: &str, bytes: &[u8], mime: &str) -> Result {
    let preflight = request(server.public, "OPTIONS", path, "Origin: https://player.example\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Headers: Range, If-None-Match, If-Range\r\n", &[]).await?;
    assert_eq!(preflight.status, 204);
    assert!(
        preflight
            .headers
            .contains("access-control-allow-methods: get, head, options\r\n")
    );
    assert!(
        preflight
            .headers
            .contains("access-control-allow-headers: range, if-none-match, if-range\r\n")
    );
    let full = request(server.public, "GET", path, "", &[]).await?;
    let tag = full
        .headers
        .lines()
        .find_map(|line| line.strip_prefix("etag: "))
        .ok_or("etag")?;
    assert!(tag.starts_with('"') && tag.ends_with('"'));
    for method in ["GET", "HEAD"] {
        for (range, expected) in [
            ("bytes=10-99".to_string(), 10..100),
            ("bytes=100-".to_string(), 100..bytes.len()),
            ("bytes=-100".to_string(), bytes.len() - 100..bytes.len()),
            ("bytes=-999999".to_string(), 0..bytes.len()),
            ("bytes=0-999999".to_string(), 0..bytes.len()),
            ("BYTES=00010-00099".to_string(), 10..100),
        ] {
            let reply = request(
                server.public,
                method,
                path,
                &format!("Range: {range}\r\n"),
                &[],
            )
            .await?;
            assert_eq!(reply.status, if method == "HEAD" { 200 } else { 206 });
            let expected = if method == "HEAD" {
                0..bytes.len()
            } else {
                expected
            };
            assert!(
                reply
                    .headers
                    .contains(&format!("content-length: {}\r\n", expected.len()))
            );
            if method == "GET" {
                assert!(reply.headers.contains(&format!(
                    "content-range: bytes {}-{}/{}\r\n",
                    expected.start,
                    expected.end - 1,
                    bytes.len()
                )));
                assert_eq!(reply.body, bytes[expected]);
            } else {
                assert!(reply.body.is_empty());
            }
            assert!(reply.headers.contains(&format!("content-type: {mime}\r\n")));
            assert!(reply.headers.contains(&format!("etag: {tag}\r\n")));
            assert!(reply.headers.contains("accept-ranges: bytes\r\n"));
            assert!(
                reply
                    .headers
                    .contains("cache-control: public, max-age=31536000, immutable\r\n")
            );
            assert!(
                reply
                    .headers
                    .contains("access-control-allow-origin: https://player.example\r\n")
            );
            assert!(
                reply.headers.contains(
                    "access-control-expose-headers: etag, accept-ranges, content-range\r\n"
                )
            );
            assert!(!reply.headers.contains("content-encoding:"));
            assert!(!reply.headers.contains("transfer-encoding:"));
        }
        for invalid in [
            "bytes=999999-",
            "bytes=50-10",
            "bytes=-",
            "bytes=x-99",
            "bytes=0-x",
            "bytes=18446744073709551616-",
            "bytes=0-18446744073709551616",
            "bytes=0-10,20-30",
            "bytes=-0",
            "bytes=+1-5",
        ] {
            let reply = request(
                server.public,
                method,
                path,
                &format!("Range: {invalid}\r\n"),
                &[],
            )
            .await?;
            assert_eq!(
                reply.status,
                if method == "HEAD" { 200 } else { 416 },
                "{invalid}"
            );
            if method == "GET" {
                assert!(
                    reply
                        .headers
                        .contains(&format!("content-range: bytes */{}\r\n", bytes.len()))
                );
                assert!(reply.headers.contains(&format!("etag: {tag}\r\n")));
                assert!(
                    reply
                        .headers
                        .contains("cache-control: public, max-age=31536000, immutable\r\n")
                );
                assert!(
                    reply
                        .headers
                        .contains("access-control-allow-origin: https://player.example\r\n")
                );
            }
            assert!(reply.body.is_empty());
        }
        for condition in [
            tag.to_string(),
            format!("W/{tag}"),
            format!("\"a,b\", W/{tag}, \"other\""),
            "*".into(),
        ] {
            let reply = request(
                server.public,
                method,
                path,
                &format!("If-None-Match: {condition}\r\nRange: bytes=999999-\r\n"),
                &[],
            )
            .await?;
            assert_eq!(reply.status, 304);
            assert!(reply.body.is_empty());
            assert!(!reply.headers.contains("content-length:"));
            assert!(!reply.headers.contains("content-range:"));
            assert!(reply.headers.contains(&format!("etag: {tag}\r\n")));
            assert!(
                reply
                    .headers
                    .contains("cache-control: public, max-age=31536000, immutable\r\n")
            );
            assert!(
                reply
                    .headers
                    .contains("access-control-allow-origin: https://player.example\r\n")
            );
        }
        for condition in [
            "\"different\"".to_string(),
            format!("{tag}, broken"),
            "W/unterminated".into(),
            format!("*, {tag}"),
        ] {
            let reply = request(
                server.public,
                method,
                path,
                &format!("If-None-Match: {condition}\r\n"),
                &[],
            )
            .await?;
            assert_eq!(reply.status, 200);
        }
    }
    for extra in [
        "Range: items=0-10\r\n",
        "Range: bytes=0-99\r\nIf-Range: \"different\"\r\n",
    ] {
        let reply = request(server.public, "GET", path, extra, &[]).await?;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, bytes);
        assert!(!reply.headers.contains("content-range:"));
    }
    let duplicate = request(
        server.public,
        "GET",
        path,
        "Range: bytes=0-10\r\nRange: bytes=20-30\r\n",
        &[],
    )
    .await?;
    assert_eq!(duplicate.status, 416);
    let duplicate = request(
        server.public,
        "GET",
        path,
        &format!("If-None-Match: \"other\"\r\nIf-None-Match: {tag}\r\n"),
        &[],
    )
    .await?;
    assert_eq!(duplicate.status, 304);
    Ok(())
}
#[tokio::test]
async fn all_audio_modes_preserve_bytes_head_playlist_auth_and_inspection() -> Result {
    let mut cfg = config();
    cfg.ui = quikcast::config::UiConfig {
        enabled: true,
        mode: quikcast::config::UiMode::Public,
        ..Default::default()
    };
    let server = Harness::start(cfg).await?;
    // UI polling shares the listener while all HLS containers retain their HTTP semantics.
    assert_eq!(
        request(server.public, "GET", "/console/status", "", &[])
            .await?
            .status,
        200
    );
    for (name, format, codec, mime, ext, init, media) in [
        ("ts", None, "mp4a.40.2", "video/mp2t", "ts", None, TS),
        (
            "aac",
            Some("packed-aac"),
            "mp4a.40.2",
            "audio/aac",
            "aac",
            None,
            AAC,
        ),
        (
            "mp3",
            Some("packed-mp3"),
            "mp4a.40.34",
            "audio/mpeg",
            "mp3",
            None,
            MP3,
        ),
        (
            "fmp4aac",
            Some("fmp4"),
            "mp4a.40.2",
            "audio/mp4",
            "m4s",
            Some(AAC_INIT),
            AAC_MEDIA,
        ),
        (
            "fmp4flac",
            Some("fmp4"),
            "fLaC",
            "audio/mp4",
            "m4s",
            Some(FLAC_INIT),
            FLAC_MEDIA,
        ),
    ] {
        let (path, g, r) = server.rendition(name, format, codec).await?;
        assert_eq!(
            request(server.public, "GET", "/console/status", "", &[])
                .await?
                .status,
            200
        );
        if let Some(init) = init {
            assert_eq!(
                server
                    .produce(
                        "PUT",
                        &format!("{path}/segments/0"),
                        Some(g),
                        Some(r),
                        mime,
                        "X-Hls-Duration-Ms: 2000\r\nX-Hls-Initialization: 1\r\n",
                        media
                    )
                    .await?
                    .status,
                409
            );
            let uri = format!("{path}/initializations/1");
            assert_eq!(
                request(
                    server.admin,
                    "PUT",
                    &uri,
                    "Content-Type: audio/mp4\r\n",
                    init
                )
                .await?
                .status,
                401
            );
            assert_eq!(
                server
                    .produce("PUT", &uri, Some(g), Some(r), mime, "", init)
                    .await?
                    .status,
                201
            );
            let public = format!("/hls/{name}/audio/{r}-init-1.mp4");
            let get = request(server.public, "GET", &public, "", &[]).await?;
            assert_eq!(get.status, 200);
            assert_eq!(get.body, init);
            assert!(get.headers.contains("content-type: audio/mp4"));
            verify_http_object(&server, &public, init, mime).await?;
            let head = request(server.public, "HEAD", &public, "", &[]).await?;
            assert!(head.body.is_empty());
            assert!(
                head.headers
                    .contains(&format!("content-length: {}", init.len()))
            );
        }
        let extra = format!(
            "X-Hls-Duration-Ms: 2000\r\n{}",
            if init.is_some() {
                "X-Hls-Initialization: 1\r\n"
            } else {
                ""
            }
        );
        let uri = format!("{path}/segments/0");
        assert_eq!(
            request(
                server.admin,
                "PUT",
                &uri,
                &format!("Content-Type: {mime}\r\n"),
                media
            )
            .await?
            .status,
            401
        );
        assert_eq!(
            server
                .produce("PUT", &uri, Some(g), Some(r), mime, &extra, media)
                .await?
                .status,
            201
        );
        let public = format!("/hls/{name}/audio/{r}-0.{ext}");
        verify_http_object(&server, &public, media, mime).await?;
        let get = request(server.public, "GET", &public, "", &[]).await?;
        assert_eq!(get.status, 200);
        assert_eq!(get.body, media);
        assert!(get.headers.contains(&format!("content-type: {mime}")));
        assert!(
            get.headers
                .contains("access-control-allow-origin: https://player.example")
        );
        let head = request(server.public, "HEAD", &public, "", &[]).await?;
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        assert!(
            head.headers
                .contains(&format!("content-length: {}", media.len()))
        );
        let mut publication = serde_json::json!({"expected_revision":0,"segments":[{"sequence":0,"duration_ms":2000}],"end":true});
        if init.is_some() {
            publication["initialization"] = 1.into();
        }
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/publication"),
                    Some(g),
                    Some(r),
                    "application/json",
                    "",
                    &serde_json::to_vec(&publication)?
                )
                .await?
                .status,
            200
        );
        let playlist = request(
            server.public,
            "GET",
            &format!("/hls/{name}/audio/index.m3u8"),
            "",
            &[],
        )
        .await?;
        let text = String::from_utf8(playlist.body)?;
        assert!(text.contains(&format!("{r}-0.{ext}")));
        assert!(text.contains(if init.is_some() {
            "#EXT-X-VERSION:7"
        } else {
            "#EXT-X-VERSION:3"
        }));
        assert_eq!(text.contains("#EXT-X-MAP"), init.is_some());
        if init.is_some() {
            assert!(text.contains(&format!("#EXT-X-MAP:URI=\"{r}-init-1.mp4\"")));
        }
        let info = server
            .inspect(&format!("/api/hls/{name}/renditions/audio"))
            .await?;
        assert_eq!(info["media_object_count"], 1);
        assert_eq!(
            info["initialization_object_count"],
            usize::from(init.is_some())
        );
        assert_eq!(info["content_type"], mime);
        if name == "fmp4flac" {
            assert_eq!(info["codec"], "flac");
            assert_eq!(info["audio_properties"]["sample_rate_hz"], 48000);
            assert_eq!(info["audio_properties"]["bits_per_sample"], 16);
        }
    }
    let caps = server.inspect("/api/server").await?;
    for name in [
        "hls-packed-aac",
        "hls-packed-mp3",
        "hls-fmp4-aac",
        "hls-fmp4-flac",
    ] {
        assert!(
            caps["capabilities"]
                .as_array()
                .ok_or("caps")?
                .iter()
                .any(|v| v == name)
        );
    }
    server.stop().await
}
#[tokio::test]
async fn type_mime_structure_namespace_and_initialization_mismatches_reject() -> Result {
    let server = Harness::start(config()).await?;
    for (name, format, codec, mime, media, wrong) in [
        ("aac", "packed-aac", "mp4a.40.2", "audio/aac", AAC, MP3),
        ("mp3", "packed-mp3", "mp4a.40.34", "audio/mpeg", MP3, AAC),
        ("mp4", "fmp4", "mp4a.40.2", "audio/mp4", AAC_MEDIA, TS),
    ] {
        let (path, g, r) = server.rendition(name, Some(format), codec).await?;
        if format == "fmp4" {
            assert_eq!(
                server
                    .produce(
                        "PUT",
                        &format!("{path}/initializations/1"),
                        Some(g),
                        Some(r),
                        mime,
                        "",
                        FLAC_INIT
                    )
                    .await?
                    .status,
                415
            );
            assert_eq!(
                server
                    .produce(
                        "PUT",
                        &format!("{path}/initializations/1"),
                        Some(g),
                        Some(r),
                        mime,
                        "",
                        &AAC_INIT[..AAC_INIT.len() - 1]
                    )
                    .await?
                    .status,
                400
            );
            assert_eq!(
                server
                    .produce(
                        "PUT",
                        &format!("{path}/initializations/1"),
                        Some(g),
                        Some(r),
                        mime,
                        "",
                        AAC_INIT
                    )
                    .await?
                    .status,
                201
            );
        }
        let extra = format!(
            "X-Hls-Duration-Ms: 2000\r\n{}",
            if format == "fmp4" {
                "X-Hls-Initialization: 1\r\n"
            } else {
                ""
            }
        );
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/segments/0"),
                    Some(g),
                    Some(r),
                    "video/mp2t",
                    &extra,
                    media
                )
                .await?
                .status,
            415
        );
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/segments/0"),
                    Some(g),
                    Some(r),
                    mime,
                    &extra,
                    wrong
                )
                .await?
                .status,
            400
        );
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/segments/0"),
                    Some(g),
                    Some(r),
                    mime,
                    &extra,
                    &media[..media.len() - 1]
                )
                .await?
                .status,
            400
        );
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/segments/0"),
                    Some(g),
                    Some(r),
                    mime,
                    &extra,
                    media
                )
                .await?
                .status,
            201
        );
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/segments/0"),
                    Some(g),
                    Some(r),
                    mime,
                    &extra,
                    media
                )
                .await?
                .status,
            409
        );
        for suffix in ["ts", "ogg", "flac", "mkv"] {
            assert_eq!(
                request(
                    server.public,
                    "GET",
                    &format!("/hls/{name}/audio/{r}-0.{suffix}"),
                    "",
                    &[]
                )
                .await?
                .status,
                404
            );
        }
        for invalid in ["../bad", "01", "bad.mp4"] {
            assert_ne!(
                server
                    .produce(
                        "PUT",
                        &format!("{path}/initializations/{invalid}"),
                        Some(g),
                        Some(r),
                        mime,
                        "",
                        AAC_INIT
                    )
                    .await?
                    .status,
                201
            );
        }
    }
    server.stop().await
}
#[tokio::test]
async fn immutable_init_replacement_and_playlist_dependency_are_atomic() -> Result {
    let server = Harness::start(config()).await?;
    let (path, g, r) = server
        .rendition("atomic", Some("fmp4"), "mp4a.40.2")
        .await?;
    let init_path = format!("{path}/initializations/1");
    let (a, b) = tokio::join!(
        server.produce(
            "PUT",
            &init_path,
            Some(g),
            Some(r),
            "audio/mp4",
            "",
            AAC_INIT
        ),
        server.produce(
            "PUT",
            &init_path,
            Some(g),
            Some(r),
            "audio/mp4",
            "",
            AAC_INIT
        )
    );
    let statuses = [a?.status, b?.status];
    assert!(statuses.contains(&201) && statuses.contains(&409));
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/segments/0"),
                Some(g),
                Some(r),
                "audio/mp4",
                "X-Hls-Duration-Ms: 2000\r\nX-Hls-Initialization: 1\r\n",
                AAC_MEDIA
            )
            .await?
            .status,
        201
    );
    let pubpath = format!("{path}/publication");
    let first = serde_json::json!({"expected_revision":0,"initialization":1,"segments":[{"sequence":0,"duration_ms":2000}]});
    assert_eq!(
        server
            .produce(
                "PUT",
                &pubpath,
                Some(g),
                Some(r),
                "application/json",
                "",
                &serde_json::to_vec(&first)?
            )
            .await?
            .status,
        200
    );
    let before = request(
        server.public,
        "GET",
        "/hls/atomic/audio/index.m3u8",
        "",
        &[],
    )
    .await?
    .body;
    let missing = serde_json::json!({"expected_revision":1,"initialization":2,"segments":[{"sequence":0,"duration_ms":2000}]});
    assert_eq!(
        server
            .produce(
                "PUT",
                &pubpath,
                Some(g),
                Some(r),
                "application/json",
                "",
                &serde_json::to_vec(&missing)?
            )
            .await?
            .status,
        409
    );
    assert_eq!(
        request(
            server.public,
            "GET",
            "/hls/atomic/audio/index.m3u8",
            "",
            &[]
        )
        .await?
        .body,
        before
    );
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/initializations/2"),
                Some(g),
                Some(r),
                "audio/mp4",
                "",
                AAC_INIT
            )
            .await?
            .status,
        201
    );
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/segments/1"),
                Some(g),
                Some(r),
                "audio/mp4",
                "X-Hls-Duration-Ms: 2000\r\nX-Hls-Initialization: 2\r\nX-Hls-Discontinuity: 1\r\n",
                AAC_MEDIA
            )
            .await?
            .status,
        201
    );
    let mixed = serde_json::json!({"expected_revision":1,"initialization":2,"segments":[{"sequence":0,"duration_ms":2000},{"sequence":1,"duration_ms":2000,"discontinuity":true}],"end":true});
    assert_eq!(
        server
            .produce(
                "PUT",
                &pubpath,
                Some(g),
                Some(r),
                "application/json",
                "",
                &serde_json::to_vec(&mixed)?
            )
            .await?
            .status,
        409
    );
    let next = serde_json::json!({"expected_revision":1,"initialization":2,"segments":[{"sequence":1,"duration_ms":2000,"discontinuity":true}],"end":true});
    assert_eq!(
        server
            .produce(
                "PUT",
                &pubpath,
                Some(g),
                Some(r),
                "application/json",
                "",
                &serde_json::to_vec(&next)?
            )
            .await?
            .status,
        200
    );
    let playlist = request(
        server.public,
        "GET",
        "/hls/atomic/audio/index.m3u8",
        "",
        &[],
    )
    .await?;
    let text = String::from_utf8(playlist.body)?;
    assert!(text.contains(&format!("{r}-init-2.mp4")));
    assert!(!text.contains(&format!("{r}-init-1.mp4")));
    assert_eq!(
        request(
            server.public,
            "GET",
            &format!("/hls/atomic/audio/{r}-init-1.mp4"),
            "",
            &[]
        )
        .await?
        .body,
        AAC_INIT
    );
    assert_eq!(
        request(
            server.public,
            "GET",
            &format!("/hls/atomic/audio/{r}-0.m4s"),
            "",
            &[]
        )
        .await?
        .body,
        AAC_MEDIA
    );
    server.stop().await
}
#[tokio::test]
async fn public_policy_applies_identically_to_every_approved_extension() -> Result {
    let mut config = config();
    config.access = Some(toml::from_str("ip_deny=['127.0.0.1']")?);
    let server = Harness::start(config).await?;
    for suffix in ["m3u8", "ts", "aac", "mp3", "mp4", "m4s"] {
        for method in ["GET", "HEAD"] {
            assert_eq!(
                request(
                    server.public,
                    method,
                    &format!("/hls/station/audio/1-0.{suffix}"),
                    "Range: bytes=0-99\r\nIf-None-Match: *\r\n",
                    &[]
                )
                .await?
                .status,
                403
            );
        }
    }
    server.stop().await
}

#[tokio::test]
async fn sighup_preserves_all_objects_and_changes_future_producer_auth() -> Result {
    struct Files(std::path::PathBuf);
    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let mut id = [0; 8];
    getrandom::fill(&mut id)?;
    let files = Files(std::env::temp_dir().join(format!(
        "quikcast-hls-audio-reload-{}",
        u64::from_le_bytes(id)
    )));
    std::fs::create_dir(&files.0)?;
    std::fs::write(files.0.join("hls"), SECRET)?;
    std::fs::write(files.0.join("token"), TOKEN)?;
    let text = "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n[management]\ntoken_file='token'\n[hls]\nsecret_file='hls'\ncors_origin='https://player.example'\nmax_segment_bytes=65536\nmax_segments=32\nrendition_budget=8388608\nallocation_budget=33554432\n[limits]\nmax_connections=64\nmax_handshakes=16\nmax_listeners=32\nlisteners_per_mount=32\nshutdown_timeout_ms=1000\n";
    std::fs::write(files.0.join("quikcast.toml"), text)?;
    let server = Harness::bound(Server::from_path(&files.0.join("quikcast.toml"))?).await?;
    let (path, g, r) = server.rendition("reload", Some("fmp4"), "fLaC").await?;
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/initializations/1"),
                Some(g),
                Some(r),
                "audio/mp4",
                "",
                FLAC_INIT
            )
            .await?
            .status,
        201
    );
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/segments/0"),
                Some(g),
                Some(r),
                "audio/mp4",
                "X-Hls-Duration-Ms: 2000\r\nX-Hls-Initialization: 1\r\n",
                FLAC_MEDIA
            )
            .await?
            .status,
        201
    );
    let before = server.inspect("/api/hls/reload/renditions/audio").await?;
    let mut original_tags = Vec::new();
    for object in [format!("{r}-init-1.mp4"), format!("{r}-0.m4s")] {
        let reply = request(
            server.public,
            "HEAD",
            &format!("/hls/reload/audio/{object}"),
            "",
            &[],
        )
        .await?;
        original_tags.push(
            reply
                .headers
                .lines()
                .find_map(|line| line.strip_prefix("etag: "))
                .ok_or("etag")?
                .to_owned(),
        );
    }
    let rotated = "hls-audio-rotated-producer-secret-0123456789";
    std::fs::write(files.0.join("hls"), rotated)?;
    std::fs::write(
        files.0.join("quikcast.toml"),
        text.replace("https://player.example", "https://new-player.example"),
    )?;
    server.reload.reload().await?;
    for (object, bytes) in [
        (format!("{r}-init-1.mp4"), FLAC_INIT),
        (format!("{r}-0.m4s"), FLAC_MEDIA),
    ] {
        let get = request(
            server.public,
            "GET",
            &format!("/hls/reload/audio/{object}"),
            "",
            &[],
        )
        .await?;
        assert_eq!(get.body, bytes);
        let tag = get
            .headers
            .lines()
            .find_map(|line| line.strip_prefix("etag: "))
            .ok_or("etag")?;
        assert!(original_tags.iter().any(|original| original == tag));
        assert!(
            get.headers
                .contains("access-control-allow-origin: https://new-player.example")
        );
    }
    assert_eq!(
        server.inspect("/api/hls/reload/renditions/audio").await?["generation"],
        before["generation"]
    );
    let uri = format!("{path}/initializations/2");
    assert_eq!(
        server
            .produce("PUT", &uri, Some(g), Some(r), "audio/mp4", "", FLAC_INIT)
            .await?
            .status,
        401
    );
    let headers = format!(
        "Authorization: Basic {}\r\nContent-Type: audio/mp4\r\nX-Hls-Generation: {g}\r\nX-Hls-Rendition-Generation: {r}\r\n",
        STANDARD.encode(format!("hls:{rotated}"))
    );
    assert_eq!(
        request(server.admin, "PUT", &uri, &headers, FLAC_INIT)
            .await?
            .status,
        201
    );
    server.stop().await
}

#[tokio::test]
async fn packed_properties_and_all_object_size_bounds_remain_fixed() -> Result {
    let server = Harness::start(config()).await?;
    let (path, g, r) = server
        .rendition("properties", Some("packed-aac"), "mp4a.40.2")
        .await?;
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/segments/0"),
                Some(g),
                Some(r),
                "audio/aac",
                "X-Hls-Duration-Ms: 2000\r\n",
                AAC
            )
            .await?
            .status,
        201
    );
    let mut changed = AAC.to_vec();
    let mut pos = 10;
    for b in &AAC[6..10] {
        pos = (pos - 10) * 128 + usize::from(*b) + 10;
    }
    while pos < changed.len() {
        let n = (usize::from(changed[pos + 3] & 3) << 11)
            | (usize::from(changed[pos + 4]) << 3)
            | usize::from(changed[pos + 5] >> 5);
        changed[pos + 2] = (changed[pos + 2] & !0x3c) | (4 << 2);
        pos += n;
    }
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/segments/1"),
                Some(g),
                Some(r),
                "audio/aac",
                "X-Hls-Duration-Ms: 2000\r\n",
                &changed
            )
            .await?
            .status,
        409
    );
    let oversized = vec![0; 65537];
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/segments/1"),
                Some(g),
                Some(r),
                "audio/aac",
                "X-Hls-Duration-Ms: 2000\r\n",
                &oversized
            )
            .await?
            .status,
        413
    );
    let (mp4, g, r) = server.rendition("size", Some("fmp4"), "mp4a.40.2").await?;
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{mp4}/initializations/1"),
                Some(g),
                Some(r),
                "audio/mp4",
                "",
                &oversized
            )
            .await?
            .status,
        413
    );
    server.stop().await
}

#[tokio::test]
async fn playlist_conditional_publication_and_range_ignorance() -> Result {
    let server = Harness::start(config()).await?;
    let (path, g, r) = server.rendition("conditional", None, "mp4a.40.2").await?;
    for sequence in 0..3 {
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/segments/{sequence}"),
                    Some(g),
                    Some(r),
                    "video/mp2t",
                    "X-Hls-Duration-Ms: 2000\r\n",
                    TS
                )
                .await?
                .status,
            201
        );
    }
    let publication = serde_json::json!({"expected_revision":0,"segments":[{"sequence":0,"duration_ms":2000},{"sequence":1,"duration_ms":2000},{"sequence":2,"duration_ms":2000}],"end":false});
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{path}/publication"),
                Some(g),
                Some(r),
                "application/json",
                "",
                &serde_json::to_vec(&publication)?
            )
            .await?
            .status,
        200
    );
    let master = "/internal/v1/hls/streams/conditional/master";
    assert_eq!(
        server
            .produce(
                "PUT",
                master,
                Some(g),
                None,
                "application/json",
                "",
                br#"{"expected_revision":0,"renditions":["audio"]}"#
            )
            .await?
            .status,
        200
    );
    for uri in [
        "/hls/conditional/audio/index.m3u8",
        "/hls/conditional/master.m3u8",
    ] {
        let first = request(server.public, "GET", uri, "", &[]).await?;
        let tag = first
            .headers
            .lines()
            .find_map(|line| line.strip_prefix("etag: "))
            .ok_or("etag")?;
        for method in ["GET", "HEAD"] {
            let normal = request(server.public, method, uri, "Range: bytes=1-10\r\n", &[]).await?;
            assert_eq!(normal.status, 200);
            assert!(normal.headers.contains(&format!("etag: {tag}\r\n")));
            assert!(normal.headers.contains("cache-control: no-cache\r\n"));
            assert!(!normal.headers.contains("accept-ranges:"));
            if method == "GET" {
                assert_eq!(normal.body, first.body);
            }
            let unchanged = request(
                server.public,
                method,
                uri,
                &format!("If-None-Match: \"other\", W/{tag}\r\nRange: bytes=invalid\r\n"),
                &[],
            )
            .await?;
            assert_eq!(unchanged.status, 304);
            assert!(unchanged.body.is_empty());
            assert!(!unchanged.headers.contains("content-length:"));
            assert!(unchanged.headers.contains("cache-control: no-cache\r\n"));
            assert!(
                unchanged
                    .headers
                    .contains("access-control-allow-origin: https://player.example\r\n")
            );
        }
        if uri.ends_with("index.m3u8") {
            assert_eq!(
                server
                    .produce(
                        "POST",
                        &format!("{path}/end"),
                        Some(g),
                        Some(r),
                        "application/json",
                        "",
                        br#"{"expected_revision":1}"#
                    )
                    .await?
                    .status,
                200
            );
        } else {
            // Existing revision validators deliberately change on identical re-publication.
            assert_eq!(
                server
                    .produce(
                        "PUT",
                        master,
                        Some(g),
                        None,
                        "application/json",
                        "",
                        br#"{"expected_revision":1,"renditions":["audio"]}"#
                    )
                    .await?
                    .status,
                200
            );
        }
        let changed = request(
            server.public,
            "GET",
            uri,
            &format!("If-None-Match: {tag}\r\n"),
            &[],
        )
        .await?;
        assert_eq!(changed.status, 200);
        assert!(!changed.headers.contains(&format!("etag: {tag}\r\n")));
        if uri.ends_with("index.m3u8") {
            assert!(String::from_utf8_lossy(&changed.body).contains("#EXT-X-ENDLIST"));
        } else {
            assert_eq!(changed.body, first.body);
        }
    }
    assert_eq!(
        request(
            server.public,
            "GET",
            &format!("/hls/conditional/audio/{r}-999.ts"),
            "Range: bytes=0-99\r\nIf-None-Match: *\r\n",
            &[]
        )
        .await?
        .status,
        404
    );
    server.stop().await
}

#[path = "support/signed.rs"]
mod signed;
#[tokio::test]
async fn signed_hls_all_modes_scope_propagation_range_and_conditional() -> Result {
    let key = signed::KeyFile::new()?;
    let mut c = config();
    for name in ["ts", "aac", "mp3", "fmp4aac", "fmp4flac"] {
        c.hls
            .as_mut()
            .ok_or("hls")?
            .listener_auth
            .insert(format!("/hls/{name}"), key.config());
    }
    let server = Harness::start(c).await?;
    for (name, format, codec, mime, ext, init, media) in [
        ("ts", None, "mp4a.40.2", "video/mp2t", "ts", None, TS),
        (
            "aac",
            Some("packed-aac"),
            "mp4a.40.2",
            "audio/aac",
            "aac",
            None,
            AAC,
        ),
        (
            "mp3",
            Some("packed-mp3"),
            "mp4a.40.34",
            "audio/mpeg",
            "mp3",
            None,
            MP3,
        ),
        (
            "fmp4aac",
            Some("fmp4"),
            "mp4a.40.2",
            "audio/mp4",
            "m4s",
            Some(AAC_INIT),
            AAC_MEDIA,
        ),
        (
            "fmp4flac",
            Some("fmp4"),
            "fLaC",
            "audio/mp4",
            "m4s",
            Some(FLAC_INIT),
            FLAC_MEDIA,
        ),
    ] {
        let (path, g, r) = server.rendition(name, format, codec).await?;
        if let Some(init) = init {
            assert_eq!(
                server
                    .produce(
                        "PUT",
                        &format!("{path}/initializations/1"),
                        Some(g),
                        Some(r),
                        mime,
                        "",
                        init
                    )
                    .await?
                    .status,
                201
            );
        }
        let extra = format!(
            "X-Hls-Duration-Ms: 2000\r\n{}",
            if init.is_some() {
                "X-Hls-Initialization: 1\r\n"
            } else {
                ""
            }
        );
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/segments/0"),
                    Some(g),
                    Some(r),
                    mime,
                    &extra,
                    media
                )
                .await?
                .status,
            201
        );
        let mut publication = serde_json::json!({"expected_revision":0,"segments":[{"sequence":0,"duration_ms":2000}],"end":true});
        if init.is_some() {
            publication["initialization"] = 1.into();
        }
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("{path}/publication"),
                    Some(g),
                    Some(r),
                    "application/json",
                    "",
                    &serde_json::to_vec(&publication)?
                )
                .await?
                .status,
            200
        );
        let master = serde_json::json!({"expected_revision":0,"renditions":["audio"]});
        assert_eq!(
            server
                .produce(
                    "PUT",
                    &format!("/internal/v1/hls/streams/{name}/master"),
                    Some(g),
                    None,
                    "application/json",
                    "",
                    &serde_json::to_vec(&master)?
                )
                .await?
                .status,
            200
        );
        let q = signed::query(signed::KEY, &format!("/hls/{name}"), signed::now()? + 30)?;
        let wrong = signed::query(signed::KEY, "/hls/other", signed::now()? + 30)?;
        let mut objects = vec![(format!("/hls/{name}/audio/{r}-0.{ext}"), media)];
        if let Some(init) = init {
            objects.push((format!("/hls/{name}/audio/{r}-init-1.mp4"), init));
        }
        for (object, bytes) in &objects {
            let authorized = format!("{object}?{q}");
            let full = request(server.public, "GET", &authorized, "", &[]).await?;
            assert_eq!(full.status, 200);
            assert_eq!(full.body, *bytes);
            assert!(full.headers.contains("cache-control: private, no-store"));
            let tag = full
                .headers
                .lines()
                .find_map(|l| l.strip_prefix("etag: "))
                .ok_or("etag")?;
            assert_eq!(
                request(
                    server.public,
                    "GET",
                    &authorized,
                    "Range: bytes=0-9\r\n",
                    &[]
                )
                .await?
                .body,
                &bytes[..10]
            );
            assert_eq!(
                request(
                    server.public,
                    "GET",
                    &authorized,
                    "Range: bytes=0-9\r\n",
                    &[]
                )
                .await?
                .status,
                206
            );
            assert_eq!(
                request(
                    server.public,
                    "GET",
                    &authorized,
                    &format!("If-None-Match: {tag}\r\n"),
                    &[]
                )
                .await?
                .status,
                304
            );
            assert_eq!(
                request(server.public, "HEAD", &authorized, "", &[])
                    .await?
                    .status,
                200
            );
            for method in ["GET", "HEAD"] {
                for query in ["", &wrong] {
                    let denied = request(
                        server.public,
                        method,
                        &format!("{object}?{query}"),
                        &format!("Range: bytes=0-9\r\nIf-None-Match: {tag}\r\n"),
                        &[],
                    )
                    .await?;
                    assert_eq!(denied.status, 403);
                    if method == "HEAD" {
                        assert!(denied.body.is_empty());
                    }
                }
            }
        }
        for playlist in [
            format!("/hls/{name}/master.m3u8"),
            format!("/hls/{name}/audio/index.m3u8"),
        ] {
            assert_eq!(
                request(server.public, "GET", &playlist, "", &[])
                    .await?
                    .status,
                403
            );
            let reply = request(
                server.public,
                "GET",
                &format!("{playlist}?{q}&ignored=never-copy"),
                "",
                &[],
            )
            .await?;
            assert_eq!(reply.status, 200);
            let text = String::from_utf8(reply.body)?;
            assert!(!text.contains("ignored"));
            for uri in text
                .lines()
                .filter(|l| !l.starts_with('#') && !l.is_empty())
            {
                assert!(uri.ends_with(&q));
            }
            if init.is_some() && playlist.ends_with("index.m3u8") {
                assert!(text.contains(&format!("-init-1.mp4?{q}\"")));
            }
            let head = request(server.public, "HEAD", &format!("{playlist}?{q}"), "", &[]).await?;
            assert_eq!(head.status, 200);
            assert!(head.body.is_empty());
        }
    }
    let status = server.inspect("/api/server").await?;
    assert_eq!(
        status["hls_listener_auth"]["/hls/aac"]["type"],
        "signed_url"
    );
    let serialized = serde_json::to_string(&status)?;
    assert!(!serialized.contains("secret_file"));
    assert!(!serialized.contains(std::str::from_utf8(signed::KEY)?));
    let expired = signed::query(signed::KEY, "/hls/aac", signed::now()? - 1)?;
    assert_eq!(
        request(
            server.public,
            "GET",
            &format!("/hls/aac/audio/index.m3u8?{expired}"),
            "If-None-Match: *\r\n",
            &[]
        )
        .await?
        .status,
        403
    );
    let metrics = request(server.admin, "GET", "/metrics", "", &[]).await?;
    assert!(String::from_utf8(metrics.body)?.contains("hls_signed_auth_denied_total 39\n"));
    server.stop().await
}

#[tokio::test]
async fn operational_hls_exact_ingest_store_and_response_bytes() -> Result {
    let server = Harness::start(config()).await?;
    let (base, generation, rendition) = server
        .rendition("operational", Some("fmp4"), "mp4a.40.2")
        .await?;
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{base}/initializations/1"),
                Some(generation),
                Some(rendition),
                "audio/mp4",
                "",
                AAC_INIT
            )
            .await?
            .status,
        201
    );
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{base}/segments/0"),
                Some(generation),
                Some(rendition),
                "audio/mp4",
                "X-Hls-Duration-Ms: 2000\r\nX-Hls-Initialization: 1\r\n",
                AAC_MEDIA
            )
            .await?
            .status,
        201
    );
    let publication = serde_json::to_vec(
        &serde_json::json!({"expected_revision":0,"initialization":1,"segments":[{"sequence":0,"duration_ms":2000}],"end":true}),
    )?;
    assert_eq!(
        server
            .produce(
                "PUT",
                &format!("{base}/publication"),
                Some(generation),
                Some(rendition),
                "application/json",
                "",
                &publication
            )
            .await?
            .status,
        200
    );
    let stats = server.inspect("/api/stats").await?;
    let size = (AAC_INIT.len() + AAC_MEDIA.len()) as u64;
    assert_eq!(stats["hls_ingest_bytes_total"], size);
    assert_eq!(stats["hls"]["retained_bytes"], size);
    assert_eq!(stats["hls"]["object_count"], 2);
    assert_eq!(stats["hls_initializations_accepted_total"], 1);
    assert_eq!(stats["hls_segments_accepted_total"], 1);
    let info = server
        .inspect("/api/hls/operational/renditions/audio")
        .await?;
    assert_eq!(info["playlist_version"], 7);
    assert_eq!(info["playlist_revision"], 1);
    assert!(
        info["last_ingest_since"]
            .as_str()
            .is_some_and(|s| s.ends_with('Z'))
    );
    let path = format!("/hls/operational/audio/{rendition}-0.m4s");
    let full = request(server.public, "GET", &path, "", &[]).await?;
    assert_eq!(full.body, AAC_MEDIA);
    let tag = full
        .headers
        .lines()
        .find_map(|s| s.strip_prefix("etag: "))
        .ok_or("etag")?;
    let range = request(server.public, "GET", &path, "Range: bytes=3-12\r\n", &[]).await?;
    assert_eq!(range.status, 206);
    assert_eq!(range.body, AAC_MEDIA[3..13]);
    for (method, headers, status) in [
        ("HEAD", "".to_owned(), 200),
        ("GET", format!("If-None-Match: {tag}\r\n"), 304),
        ("GET", "Range: bytes=999999-\r\n".to_owned(), 416),
    ] {
        let response = request(server.public, method, &path, &headers, &[]).await?;
        assert_eq!(response.status, status);
        assert!(response.body.is_empty());
    }
    let stats = server.inspect("/api/stats").await?;
    assert_eq!(
        stats["hls_body_bytes_sent_total"],
        (AAC_MEDIA.len() + 10) as u64
    );
    assert_eq!(stats["hls_get_responses_total"], 4);
    assert_eq!(stats["hls_head_responses_total"], 1);
    assert_eq!(stats["hls_partial_responses_total"], 1);
    assert_eq!(stats["hls_not_modified_responses_total"], 1);
    assert_eq!(stats["hls_range_rejections_total"], 1);
    assert_eq!(stats["hls_ingest_bytes_total"], size);
    server.stop().await
}
