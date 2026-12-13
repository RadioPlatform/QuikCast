use quikcast::{
    config::{Config, ManagementConfig, MountConfig, RelayConfig},
    server::Server,
};
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const TOKEN: &str = "relay-test-management-token-0123456789";
const SECRET: &str = "relay-local-mount-secret-0123456789";
const MP3: &[u8] = include_bytes!("../fixtures/audio/tone.mp3");
struct Harness {
    public: SocketAddr,
    admin: SocketAddr,
    shutdown: CancellationToken,
    task: Option<JoinHandle<std::result::Result<(), quikcast::error::Error>>>,
}
impl Harness {
    async fn start(config: Config) -> Result<Self> {
        let bound = Server::new(config)?.bind().await?;
        let h = Self {
            public: bound.address()?,
            admin: bound.admin_address()?,
            shutdown: bound.shutdown_token(),
            task: Some(tokio::spawn(bound.run())),
        };
        Ok(h)
    }
    async fn stop(mut self) -> Result {
        self.shutdown.cancel();
        timeout(
            Duration::from_secs(3),
            self.task.take().ok_or("missing task")?,
        )
        .await???;
        Ok(())
    }
    async fn api(&self, method: &str, path: &str) -> Result<(u16, serde_json::Value)> {
        let response=request(self.admin,format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\n\r\n").as_bytes()).await?;
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("header")?;
        let status = std::str::from_utf8(&response[..split])?
            .split_whitespace()
            .nth(1)
            .ok_or("status")?
            .parse()?;
        let body = &response[split + 4..];
        Ok((
            status,
            if body.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_slice(body)?
            },
        ))
    }
    async fn state(&self, expected: &str) -> Result<serde_json::Value> {
        timeout(Duration::from_secs(3), async {
            loop {
                let (code, info) = self.api("GET", "/api/relays/relay").await?;
                assert_eq!(code, 200);
                if info["state"] == expected {
                    return Ok(info);
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?
    }
    async fn listener(&self, icy: bool) -> Result<TcpStream> {
        let mut stream = TcpStream::connect(self.public).await?;
        stream
            .write_all(
                format!(
                    "GET /relay HTTP/1.1\r\nHost: localhost\r\n{}\r\n",
                    if icy { "icy-metadata: 1\r\n" } else { "" }
                )
                .as_bytes(),
            )
            .await?;
        let headers = read_head(&mut stream).await?;
        assert!(
            headers.starts_with(b"HTTP/1.0 200"),
            "{}",
            String::from_utf8_lossy(&headers)
        );
        Ok(stream)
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
fn config(url: String) -> Config {
    let mut c = Config {
        listen: ([127, 0, 0, 1], 0).into(),
        admin_listen: ([127, 0, 0, 1], 0).into(),
        management: Some(ManagementConfig {
            token: Some(TOKEN.into()),
            token_file: None,
            ..Default::default()
        }),
        ..Config::default()
    };
    c.limits.max_connections = 32;
    c.limits.max_handshakes = 8;
    c.limits.max_listeners = 16;
    c.limits.listeners_per_mount = 16;
    c.limits.join_bytes = 0;
    c.mounts = vec!["/relay", "/local"]
        .into_iter()
        .map(|path| MountConfig {
            path: path.into(),
            fallback: None,
            username: "source".into(),
            secret: Some(SECRET.into()),
            secret_file: None,
            listener_limit: None,
            access: None,
            source_access: None,
            charset: None,
            max_listener_duration: 0,
            hide_listener_count: false,
            max_bitrate_kbps: None,
            fallback_when_full: false,
            silence: None,
            silence_format: None,
            silence_file: None,
            description: None,
            genre: None,
            intro: None,
            headers: Default::default(),
            listener_auth: Default::default(),
        })
        .collect();
    c.relays = vec![RelayConfig {
        mount: "/relay".into(),
        url: Some(url),
        connect_timeout_ms: 400,
        header_timeout_ms: 400,
        audio_timeout_ms: 2000,
        initial_backoff_ms: 80,
        max_backoff_ms: 320,
        stable_connection_ms: 250,
        jitter_percent: 0,
        ..RelayConfig::default()
    }];
    c
}
async fn read_head(stream: &mut TcpStream) -> Result<Vec<u8>> {
    timeout(Duration::from_secs(2), async {
        let mut out = Vec::new();
        while !out.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            stream.read_exact(&mut b).await?;
            out.push(b[0]);
            if out.len() > 16384 {
                return Err("large header".into());
            }
        }
        Ok(out)
    })
    .await?
}
async fn request(address: SocketAddr, bytes: &[u8]) -> Result<Vec<u8>> {
    let mut s = TcpStream::connect(address).await?;
    s.write_all(bytes).await?;
    let mut out = vec![];
    timeout(Duration::from_secs(2), s.read_to_end(&mut out)).await??;
    Ok(out)
}
enum Command {
    Data(Vec<u8>),
    Close,
}
struct Upstream {
    address: SocketAddr,
    commands: mpsc::Sender<Command>,
    requests: mpsc::Receiver<Vec<u8>>,
    count: Arc<AtomicUsize>,
    cancel: CancellationToken,
    task: Option<JoinHandle<Result>>,
}
impl Upstream {
    async fn start(headers: &str, chunked: bool) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let (commands, mut receiver) = mpsc::channel::<Command>(8);
        let (events, requests) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let response = headers.as_bytes().to_vec();
        let task = tokio::spawn(async move {
            loop {
                let (mut socket, _) = tokio::select! {biased;_=stop.cancelled()=>break,result=listener.accept()=>result?};
                seen.fetch_add(1, Ordering::Relaxed);
                let request = read_head(&mut socket).await?;
                events.send(request).await?;
                socket.write_all(&response).await?;
                loop {
                    let mut probe = [0];
                    tokio::select! {biased;
                        _=stop.cancelled()=>return Ok(()),
                        result=socket.read(&mut probe)=>{if result?==0 {break;}},
                        cmd=receiver.recv()=>match cmd {Some(Command::Close)=>break,Some(Command::Data(bytes))=>{
                            if chunked {for b in bytes.chunks(127) {socket.write_all(format!("{:x}\r\n",b.len()).as_bytes()).await?;socket.write_all(b).await?;socket.write_all(b"\r\n").await?;}}
                            else {socket.write_all(&bytes).await?;}
                        },None=>return Ok(())},
                    }
                }
            }
            Ok(())
        });
        Ok(Self {
            address,
            commands,
            requests,
            count,
            cancel,
            task: Some(task),
        })
    }
    fn url(&self) -> String {
        format!("http://{}/stream", self.address)
    }
    async fn accepted(&mut self) -> Result<Vec<u8>> {
        timeout(Duration::from_secs(3), self.requests.recv())
            .await?
            .ok_or_else(|| "no request".into())
    }
    async fn data(&self, data: Vec<u8>) -> Result {
        self.commands.send(Command::Data(data)).await?;
        Ok(())
    }
    async fn close(&self) -> Result {
        self.commands.send(Command::Close).await?;
        Ok(())
    }
    async fn stop(mut self) -> Result {
        self.cancel.cancel();
        timeout(Duration::from_secs(3), self.task.take().ok_or("task")?).await???;
        Ok(())
    }
}
impl Drop for Upstream {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[tokio::test]
async fn relay_chunked_audio_is_exact_and_mount_is_exclusive() -> Result {
    let mut upstream=Upstream::start("HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nTransfer-Encoding: chunked\r\nicy-name: Remote station\r\n\r\n",true).await?;
    let mut settings = config(upstream.url());
    settings.mounts[0].source_access = Some(toml::from_str("ip_allow=['127.0.0.1']")?);
    let server = Harness::start(settings).await?;
    let get = upstream.accepted().await?;
    assert!(
        String::from_utf8(get)?
            .to_lowercase()
            .contains("icy-metadata: 1")
    );
    server.state("connected").await?;
    let mut listener = server.listener(false).await?;
    upstream.data(MP3[..4096].to_vec()).await?;
    let mut received = vec![0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut received)).await??;
    assert_eq!(received, MP3[..4096]);
    let auth = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("source:{SECRET}"),
    );
    let response=request(server.public,format!("PUT /relay HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {auth}\r\nContent-Type: audio/mpeg\r\nContent-Length: 0\r\n\r\n").as_bytes()).await?;
    assert!(response.starts_with(b"HTTP/1.0 409") || response.starts_with(b"HTTP/1.1 409"));
    let (_, stats) = server.api("GET", "/api/relays/relay").await?;
    assert_eq!(stats["audio_bytes_total"], 4096);
    assert_eq!(stats["response_body_bytes_total"], 4096);
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}
#[tokio::test]
async fn remote_icy_is_stripped_track_normalized_and_bad_text_isolated() -> Result {
    let mut upstream = Upstream::start(
        "HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\nicy-metaint: 512\r\n\r\n",
        false,
    )
    .await?;
    let server = Harness::start(config(upstream.url())).await?;
    upstream.accepted().await?;
    server.state("connected").await?;
    let mut listener = server.listener(false).await?;
    let mut wire = vec![];
    for (i, audio) in MP3[..4096].chunks(512).enumerate() {
        wire.extend_from_slice(audio);
        // An upstream ";" (AzuraCast joins artists with it) is served unchanged; a
        // control character still rejects the block and keeps the last title; and,
        // as in icecast-kh, a title ends at its first "';" instead of being rejected.
        let title = if i == 0 {
            b"StreamTitle='Aso; Khadisma - Little Windy';".as_slice()
        } else if i == 1 {
            b"StreamTitle='bad\ttitle';".as_slice()
        } else if i == 2 {
            b"StreamTitle='Odd Panda; Hikari - Idyllic Delight';Junk';".as_slice()
        } else {
            b"".as_slice()
        };
        let n = title.len().div_ceil(16) * 16;
        wire.push((n / 16) as u8);
        wire.extend_from_slice(title);
        wire.resize(wire.len() + n - title.len(), 0);
    }
    upstream.data(wire).await?;
    let mut received = vec![0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut received)).await??;
    assert_eq!(received, MP3[..4096]);
    let (_, source) = server.api("GET", "/api/sources/relay").await?;
    assert_eq!(
        source["track"]["title"],
        "Odd Panda; Hikari - Idyllic Delight"
    );
    let (_, info) = server.api("GET", "/api/relays/relay").await?;
    assert_eq!(info["metadata_rejections_total"], 1);
    assert!(info["response_body_bytes_total"].as_u64().ok_or("bytes")? > 4096);
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}
#[tokio::test]
async fn eof_retries_but_operator_disconnect_stops_until_reconnect() -> Result {
    let mut upstream =
        Upstream::start("HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n", false).await?;
    let server = Harness::start(config(upstream.url())).await?;
    upstream.accepted().await?;
    let first = server.state("connected").await?;
    upstream.close().await?;
    upstream.accepted().await?;
    let second = server.state("connected").await?;
    assert!(second["generation"].as_u64() > first["generation"].as_u64());
    assert_eq!(second["reconnects_total"], 1);
    let generation = second["generation"].as_u64().ok_or("generation")?;
    assert_eq!(
        server
            .api(
                "DELETE",
                &format!("/api/sources/relay?generation={generation}")
            )
            .await?
            .0,
        204
    );
    let stopped = server.state("stopped").await?;
    assert_eq!(stopped["stopped_reason"], "administrative_stop");
    sleep(Duration::from_millis(400)).await;
    assert_eq!(upstream.count.load(Ordering::Relaxed), 2);
    let revision = stopped["revision"].as_u64().ok_or("revision")?;
    assert_eq!(
        server.api("POST", "/api/relays/relay?revision=0").await?.0,
        409
    );
    assert_eq!(
        server
            .api("POST", &format!("/api/relays/relay?revision={revision}"))
            .await?
            .0,
        202
    );
    upstream.accepted().await?;
    server.state("connected").await?;
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}
#[tokio::test]
async fn drain_keeps_connected_relay_but_blocks_reconnect_after_eof() -> Result {
    let mut upstream =
        Upstream::start("HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n", false).await?;
    let server = Harness::start(config(upstream.url())).await?;
    upstream.accepted().await?;
    server.state("connected").await?;
    let mut listener = server.listener(false).await?;
    assert_eq!(server.api("POST", "/api/server/drain").await?.0, 200);
    assert_eq!(server.api("POST", "/api/relays/relay").await?.0, 503);
    upstream.data(MP3[..4096].to_vec()).await?;
    let mut bytes = vec![0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, MP3[..4096]);
    upstream.close().await?;
    let stopped = server.state("stopped").await?;
    assert_eq!(stopped["stopped_reason"], "server_draining");
    sleep(Duration::from_millis(400)).await;
    assert_eq!(upstream.count.load(Ordering::Relaxed), 1);
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}
#[tokio::test]
async fn stop_and_shutdown_cancel_incomplete_headers_without_worker_loss() -> Result {
    let mut upstream = Upstream::start("HTTP/1.1 200 OK\r\nContent-Type:", false).await?;
    let server = Harness::start(config(upstream.url())).await?;
    upstream.accepted().await?;
    for _ in 0..4 {
        assert_eq!(server.api("DELETE", "/api/relays/relay").await?.0, 202);
        server.state("stopped").await?;
        assert_eq!(server.api("POST", "/api/relays/relay").await?.0, 202);
        upstream.accepted().await?;
    }
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}
#[tokio::test]
async fn bad_upstreams_are_local_and_backoff_does_not_hammer() -> Result {
    for headers in [
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nicy-metaint: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n",
    ] {
        let mut upstream = Upstream::start(headers, false).await?;
        let server = Harness::start(config(upstream.url())).await?;
        upstream.accepted().await?;
        let info = server.state("backoff").await?;
        assert!(info["last_error"].is_string());
        assert!(info["generation"].is_null());
        let auth = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            format!("source:{SECRET}"),
        );
        let mut local = TcpStream::connect(server.public).await?;
        local.write_all(format!("PUT /local HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {auth}\r\nContent-Type: audio/mpeg\r\n\r\n").as_bytes()).await?;
        assert!(read_head(&mut local).await?.starts_with(b"HTTP/1.0 200"));
        assert_eq!(server.api("GET", "/api/server").await?.0, 200);
        sleep(Duration::from_millis(40)).await;
        assert_eq!(upstream.count.load(Ordering::Relaxed), 1);
        server.stop().await?;
        upstream.stop().await?;
    }
    Ok(())
}
#[tokio::test]
async fn aac_and_ogg_formats_use_existing_source_validation_and_late_join() -> Result {
    for (mime, audio, codec) in [
        (
            "audio/aac",
            include_bytes!("../fixtures/audio/aac.adts").as_slice(),
            "aac",
        ),
        (
            "audio/ogg",
            include_bytes!("../fixtures/audio/vorbis.ogg").as_slice(),
            "vorbis",
        ),
        (
            "audio/ogg",
            include_bytes!("../fixtures/audio/opus.ogg").as_slice(),
            "opus",
        ),
    ] {
        // EOS deliberately closes the initialization contract. Exercise an active
        // Ogg chain, as the existing late-join tests do, by withholding its EOS page.
        let audio = if mime == "audio/ogg" {
            let mut position = 0;
            let mut last = 0;
            while position < audio.len() {
                last = position;
                let segments = usize::from(audio[position + 26]);
                let size = 27
                    + segments
                    + audio[position + 27..position + 27 + segments]
                        .iter()
                        .map(|n| usize::from(*n))
                        .sum::<usize>();
                position += size;
            }
            &audio[..last]
        } else {
            audio
        };
        let mut upstream = Upstream::start(
            &format!("HTTP/1.0 200 OK\r\nContent-Type: {mime}\r\n\r\n"),
            false,
        )
        .await?;
        let mut c = config(upstream.url());
        c.limits.join_bytes = 65536;
        let server = Harness::start(c).await?;
        upstream.accepted().await?;
        server.state("connected").await?;
        upstream.data(audio.to_vec()).await?;
        timeout(Duration::from_secs(2), async {
            loop {
                let (_, info) = server.api("GET", "/api/relays/relay").await?;
                if info["audio_bytes_total"] == audio.len() {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .await??;
        let (_, source) = server.api("GET", "/api/sources/relay").await?;
        assert_eq!(source["codec"], codec);
        let mut listener = server.listener(false).await?;
        let mut first = [0u8; 16];
        timeout(Duration::from_secs(2), listener.read_exact(&mut first)).await??;
        if mime == "audio/ogg" {
            assert_eq!(&first[..4], b"OggS");
        } else {
            assert_eq!(&first[..2], &audio[..2]);
        }
        server.stop().await?;
        upstream.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn incomplete_metadata_cannot_keep_audio_inactivity_alive() -> Result {
    let mut upstream = Upstream::start(
        "HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\nicy-metaint: 1\r\n\r\n",
        false,
    )
    .await?;
    let mut c = config(upstream.url());
    c.relays[0].audio_timeout_ms = 160;
    c.relays[0].initial_backoff_ms = 400;
    c.relays[0].max_backoff_ms = 400;
    let server = Harness::start(c).await?;
    upstream.accepted().await?;
    server.state("connected").await?;
    upstream.data(vec![0xff, 255]).await?;
    for _ in 0..3 {
        sleep(Duration::from_millis(35)).await;
        upstream.data(vec![b'x'; 32]).await?;
    }
    let info = server.state("backoff").await?;
    assert_eq!(info["last_error"], "audio_timeout");
    assert_eq!(info["audio_bytes_total"], 1);
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}
#[tokio::test]
async fn failed_relay_preserves_hls_registration_and_private_management() -> Result {
    let mut upstream = Upstream::start(
        "HTTP/1.0 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
        false,
    )
    .await?;
    let mut c = config(upstream.url());
    c.hls = Some(quikcast::hls::HlsConfig {
        username: "hls".into(),
        secret: Some("independent-hls-secret-0123456789".into()),
        secret_file: None,
        ..Default::default()
    });
    let server = Harness::start(c).await?;
    upstream.accepted().await?;
    let info = server.state("backoff").await?;
    assert_eq!(info["last_upstream_status"], 401);
    assert_eq!(info["last_error"], "upstream_authentication");
    let auth = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        "hls:independent-hls-secret-0123456789",
    );
    let response=request(server.admin,format!("PUT /internal/v1/hls/streams/independent HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {auth}\r\nContent-Length: 0\r\n\r\n").as_bytes()).await?;
    assert!(response.starts_with(b"HTTP/1.1 201"));
    assert_eq!(server.api("GET", "/api/hls/independent").await?.0, 200);
    let response = request(
        server.admin,
        b"GET /api/relays HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(response.starts_with(b"HTTP/1.1 401"));
    let (_, stats) = server.api("GET", "/api/stats").await?;
    assert_eq!(stats["relays"]["configured"], 1);
    assert!(
        stats["relays"]["failures_total"]
            .as_u64()
            .is_some_and(|n| n >= 1)
    );
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}

#[tokio::test]
async fn exponential_retry_caps_and_resets_after_stable_connection() -> Result {
    let mut upstream =
        Upstream::start("HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n", false).await?;
    let server = Harness::start(config(upstream.url())).await?;
    upstream.accepted().await?;
    server.state("connected").await?;
    let mut listener = server.listener(false).await?;
    for delay in [80, 160, 320, 320] {
        upstream.close().await?;
        let info = server.state("backoff").await?;
        assert_eq!(info["retry_delay_ms"], delay);
        upstream.accepted().await?;
        server.state("connected").await?;
    }
    let mut byte = [0];
    assert_eq!(
        timeout(Duration::from_secs(1), listener.read(&mut byte)).await??,
        0
    );
    sleep(Duration::from_millis(280)).await;
    upstream.close().await?;
    let info = server.state("backoff").await?;
    assert_eq!(info["retry_delay_ms"], 80);
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}

#[tokio::test]
async fn upstream_basic_auth_is_loaded_from_file_and_hidden_in_snapshots() -> Result {
    struct SecretFile(std::path::PathBuf);
    impl Drop for SecretFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!(
        "quikcast-relay-auth-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let file = SecretFile(path);
    std::fs::write(&file.0, b"remote-password\r\n")?;
    let mut upstream =
        Upstream::start("HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n", false).await?;
    let mut c = config(upstream.url());
    c.relays[0].username = Some("remote".into());
    c.relays[0].secret_file = Some(file.0.clone());
    let server = Harness::start(c).await?;
    let request = String::from_utf8(upstream.accepted().await?)?;
    let basic = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        "remote:remote-password",
    );
    assert!(request.contains(&format!("authorization: Basic {basic}")));
    let info = server.state("connected").await?.to_string();
    for hidden in [
        "remote-password",
        basic.as_str(),
        upstream.url().as_str(),
        file.0.to_str().ok_or("path")?,
    ] {
        assert!(!info.contains(hidden));
    }
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}

#[tokio::test]
async fn fallback_encoder_to_relay_then_relay_to_local_backup() -> Result {
    let mut upstream = Upstream::start(
        "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nicy-name: Relay backup\r\n\r\n",
        false,
    )
    .await?;
    let mut settings = config(upstream.url());
    settings.mounts[0].fallback = Some("/local".into());
    settings.mounts.push(MountConfig {
        path: "/main".into(),
        fallback: Some("/relay".into()),
        username: "source".into(),
        secret: Some(SECRET.into()),
        secret_file: None,
        listener_limit: None,
        access: None,
        source_access: None,
        charset: None,
        max_listener_duration: 0,
        hide_listener_count: false,
        max_bitrate_kbps: None,
        fallback_when_full: false,
        silence: None,
        silence_format: None,
        silence_file: None,
        description: None,
        genre: None,
        intro: None,
        headers: Default::default(),
        listener_auth: Default::default(),
    });
    let server = Harness::start(settings).await?;
    upstream.accepted().await?;
    server.state("connected").await?;
    let mut sink = TcpStream::connect(server.public).await?;
    sink.write_all(b"GET /main HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let headers = String::from_utf8(read_head(&mut sink).await?)?.to_lowercase();
    assert!(headers.contains("icy-name: relay backup"));
    upstream.data(MP3[..4096].to_vec()).await?;
    let mut bytes = vec![0; 4096];
    timeout(Duration::from_secs(2), sink.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, MP3[..4096]);
    let record = server.api("GET", "/api/listeners?mount=%2Frelay").await?.1;
    assert_eq!(record["items"][0]["requested_mount"], "/main");
    assert_eq!(record["items"][0]["serving_mount"], "/relay");
    // Stopping the relay uses the ordinary generation-close path; reconnect resolves again.
    assert_eq!(server.api("DELETE", "/api/relays/relay").await?.0, 202);
    server.state("stopped").await?;
    let mut end = Vec::new();
    timeout(Duration::from_secs(2), sink.read_to_end(&mut end)).await??;
    assert!(end.is_empty());
    let auth = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("source:{SECRET}"),
    );
    let mut local = TcpStream::connect(server.public).await?;
    local.write_all(format!("PUT /local HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {auth}\r\nContent-Type: audio/mpeg\r\n\r\n").as_bytes()).await?;
    assert!(read_head(&mut local).await?.starts_with(b"HTTP/1.0 200"));
    let mut reconnected = TcpStream::connect(server.public).await?;
    reconnected
        .write_all(b"GET /main HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    assert!(
        read_head(&mut reconnected)
            .await?
            .starts_with(b"HTTP/1.0 200")
    );
    local.write_all(&MP3[..4096]).await?;
    timeout(Duration::from_secs(2), reconnected.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, MP3[..4096]);
    let record = server.api("GET", "/api/listeners?mount=%2Flocal").await?.1;
    assert_eq!(record["items"][0]["requested_mount"], "/main");
    assert_eq!(record["items"][0]["serving_mount"], "/local");
    drop(local);
    drop(sink);
    drop(reconnected);
    server.stop().await?;
    upstream.stop().await
}

#[tokio::test]
async fn source_access_does_not_authorize_internal_relay_claim_or_upstream() -> Result {
    let mut upstream =
        Upstream::start("HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n", false).await?;
    let mut settings = config(upstream.url());
    settings.mounts[0].source_access = Some(toml::from_str("ip_deny=['0.0.0.0/0','::/0']")?);
    let server = Harness::start(settings).await?;
    upstream.accepted().await?;
    server.state("connected").await?;
    let mut listener = server.listener(false).await?;
    upstream.data(MP3[..4096].to_vec()).await?;
    let mut received = vec![0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut received)).await??;
    assert_eq!(received, MP3[..4096]);
    let info = server.api("GET", "/api/mounts/relay").await?.1;
    assert_eq!(info["source_access"]["ip_deny_rules"], 2);
    assert!(!info["source"].is_null());
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}

fn failover_config(urls: Vec<String>) -> Config {
    let mut config = config(String::new());
    config.relays[0].url = None;
    config.relays[0].urls = Some(urls);
    config
}
async fn relay_metric(server: &Harness, name: &str) -> Result<u64> {
    let bytes = request(server.admin, b"GET /metrics HTTP/1.0\r\n\r\n").await?;
    String::from_utf8(bytes)?
        .lines()
        .find_map(|line| {
            line.strip_prefix(&format!("{name} "))
                .and_then(|s| s.parse().ok())
        })
        .ok_or_else(|| "missing metric".into())
}
async fn selected(server: &Harness, index: usize) -> Result<serde_json::Value> {
    timeout(Duration::from_secs(3), async {
        loop {
            let (code, info) = server.api("GET", "/api/relays/relay").await?;
            assert_eq!(code, 200);
            if info["state"] == "connected" && info["current_upstream_index"] == index {
                return Ok(info);
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?
}
const STREAM_HEADERS: &str = "HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n";

#[tokio::test]
async fn failover_runtime_generation_sticky_backup_later_candidate_and_reconnect() -> Result {
    let mut a = Upstream::start(STREAM_HEADERS, false).await?;
    let mut b = Upstream::start(STREAM_HEADERS, false).await?;
    let mut c = Upstream::start(STREAM_HEADERS, false).await?;
    let server = Harness::start(failover_config(vec![a.url(), b.url(), c.url()])).await?;
    a.accepted().await?;
    let first = selected(&server, 0).await?;
    let mut old = server.listener(false).await?;
    a.data(MP3[..4096].to_vec()).await?;
    let mut audio = [0; 4096];
    timeout(Duration::from_secs(2), old.read_exact(&mut audio)).await??;
    assert_eq!(audio, MP3[..4096]);
    a.close().await?;
    b.accepted().await?;
    let second = selected(&server, 1).await?;
    assert_ne!(first["generation"], second["generation"]);
    assert!(
        second["connected_since"]
            .as_str()
            .is_some_and(|s| s.ends_with('Z'))
    );
    assert_eq!(second["failovers_total"], 1);
    assert_eq!(second["upstream_failures_total"], 1);
    assert_eq!(second["last_failure"], "upstream_eof");
    let mut tail = Vec::new();
    timeout(Duration::from_secs(2), old.read_to_end(&mut tail)).await??;
    assert!(tail.is_empty());
    // A is already accepting connections again, but healthy B gets no probes/failback.
    sleep(Duration::from_millis(100)).await;
    assert_eq!(a.count.load(Ordering::Relaxed), 1);
    assert_eq!(c.count.load(Ordering::Relaxed), 0);
    let mut fresh = server.listener(false).await?;
    b.data(MP3[..4096].to_vec()).await?;
    timeout(Duration::from_secs(2), fresh.read_exact(&mut audio)).await??;
    assert_eq!(audio, MP3[..4096]);
    assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 1);
    b.close().await?;
    c.accepted().await?;
    let third = selected(&server, 2).await?;
    assert_ne!(second["generation"], third["generation"]);
    assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 2);
    assert_eq!(
        relay_metric(&server, "relay_upstream_failures_total").await?,
        2
    );
    // Manual reconnect resets to A, but does not count as another failover.
    assert_eq!(server.api("POST", "/api/relays/relay").await?.0, 202);
    a.accepted().await?;
    selected(&server, 0).await?;
    assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 2);
    server.api("DELETE", "/api/relays/relay").await?;
    server.state("stopped").await?;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(b.count.load(Ordering::Relaxed), 1);
    assert_eq!(c.count.load(Ordering::Relaxed), 1);
    assert_eq!(
        relay_metric(&server, "relay_upstream_failures_total").await?,
        2
    );
    server.stop().await?;
    a.stop().await?;
    b.stop().await?;
    c.stop().await
}

#[tokio::test]
async fn failover_http_auth_status_headers_and_media_failures_try_backup_promptly() -> Result {
    for response in [
        "HTTP/1.0 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.0 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.0 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n",
        "INVALID RESPONSE\r\n\r\n",
        "HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\n",
    ] {
        let mut a = Upstream::start(response, false).await?;
        let mut b = Upstream::start(STREAM_HEADERS, false).await?;
        let mut settings = failover_config(vec![a.url(), b.url()]);
        settings.relays[0].initial_backoff_ms = 2000;
        settings.relays[0].max_backoff_ms = 2000;
        let server = Harness::start(settings).await?;
        a.accepted().await?;
        timeout(Duration::from_secs(1), b.accepted()).await??;
        let info = selected(&server, 1).await?;
        assert_eq!(info["upstream_count"], 2);
        assert_eq!(info["consecutive_failures"], 1);
        assert!(!info["last_failure"].is_null());
        assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 1);
        assert_eq!(
            relay_metric(&server, "relay_upstream_failures_total").await?,
            1
        );
        server.stop().await?;
        a.stop().await?;
        b.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn failover_exhausted_cycle_backs_off_then_restarts_primary() -> Result {
    let failure = "HTTP/1.0 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
    let mut a = Upstream::start(failure, false).await?;
    let mut b = Upstream::start(failure, false).await?;
    let mut c = Upstream::start(failure, false).await?;
    let mut settings = failover_config(vec![a.url(), b.url(), c.url()]);
    settings.relays[0].initial_backoff_ms = 500;
    settings.relays[0].max_backoff_ms = 1000;
    let server = Harness::start(settings).await?;
    a.accepted().await?;
    b.accepted().await?;
    c.accepted().await?;
    let first = server.state("backoff").await?;
    assert_eq!(first["attempt_cycle"], 1);
    assert_eq!(first["attempts_total"], 3);
    assert_eq!(first["consecutive_failures"], 3);
    assert_eq!(first["retry_delay_ms"], 500);
    assert!(first["current_upstream_index"].is_null());
    assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 2);
    // The next primary request must wait for the cycle backoff, not a tight C -> A loop.
    assert!(
        timeout(Duration::from_millis(150), a.accepted())
            .await
            .is_err()
    );
    a.accepted().await?;
    b.accepted().await?;
    c.accepted().await?;
    let second = server.state("backoff").await?;
    assert_eq!(second["attempt_cycle"], 2);
    assert_eq!(second["attempts_total"], 6);
    assert_eq!(second["cycles_exhausted_total"], 2);
    assert_eq!(second["upstream_failures_total"], 6);
    assert!(
        second["backoff_until"]
            .as_str()
            .is_some_and(|s| s.ends_with('Z'))
    );
    assert_eq!(
        relay_metric(&server, "relay_cycles_exhausted_total").await?,
        2
    );
    assert_eq!(second["retry_delay_ms"], 1000);
    assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 4);
    assert_eq!(
        relay_metric(&server, "relay_upstream_failures_total").await?,
        6
    );
    server.stop().await?;
    a.stop().await?;
    b.stop().await?;
    c.stop().await
}

#[tokio::test]
async fn failover_three_candidates_preserve_order_and_sanitized_origin() -> Result {
    let mut a = Upstream::start(
        "HTTP/1.0 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
        false,
    )
    .await?;
    let mut b = Upstream::start(
        "HTTP/1.0 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n",
        false,
    )
    .await?;
    let mut c = Upstream::start(STREAM_HEADERS, false).await?;
    let server = Harness::start(failover_config(vec![
        a.url(),
        b.url(),
        format!("{}?token=do-not-expose", c.url()),
    ]))
    .await?;
    a.accepted().await?;
    b.accepted().await?;
    let request = String::from_utf8(c.accepted().await?)?;
    assert!(request.contains("token=do-not-expose"));
    let info = selected(&server, 2).await?;
    assert_eq!(info["attempts_total"], 3);
    assert_eq!(info["consecutive_failures"], 2);
    assert_eq!(info["current_upstream"], format!("http://{}", c.address));
    assert!(!info.to_string().contains("do-not-expose"));
    assert!(!info.to_string().contains("/stream"));
    server.stop().await?;
    a.stop().await?;
    b.stop().await?;
    c.stop().await
}

#[tokio::test]
async fn failover_parser_initialization_and_header_audio_timeouts_are_bounded() -> Result {
    for mode in ["headers", "audio", "parser"] {
        let headers = if mode == "headers" {
            ""
        } else {
            "HTTP/1.0 200 OK\r\nContent-Type: audio/ogg\r\n\r\n"
        };
        let mut a = Upstream::start(headers, false).await?;
        let mut b = Upstream::start(STREAM_HEADERS, false).await?;
        let mut settings = failover_config(vec![a.url(), b.url()]);
        settings.relays[0].header_timeout_ms = 100;
        settings.relays[0].audio_timeout_ms = 150;
        let server = Harness::start(settings).await?;
        a.accepted().await?;
        if mode == "parser" {
            let info = selected(&server, 0).await?;
            assert_eq!(info["upstream_usable"], false);
            a.data(vec![b'x'; 256]).await?;
        }
        b.accepted().await?;
        let info = selected(&server, 1).await?;
        assert_eq!(
            info["last_failure"],
            match mode {
                "headers" => "header_timeout",
                "audio" => "audio_timeout",
                _ => "unsupported_or_invalid_media",
            }
        );
        assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 1);
        server.stop().await?;
        a.stop().await?;
        b.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn failover_cross_codec_reconnect_has_new_mime_initialization_and_metadata() -> Result {
    let mut a = Upstream::start(
        "HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\nicy-name: Primary\r\n\r\n",
        false,
    )
    .await?;
    let mut b = Upstream::start(
        "HTTP/1.0 200 OK\r\nContent-Type: audio/ogg\r\nicy-name: Backup\r\n\r\n",
        false,
    )
    .await?;
    let mut settings = failover_config(vec![a.url(), b.url()]);
    settings.limits.join_bytes = 65536;
    let server = Harness::start(settings).await?;
    a.accepted().await?;
    let first = selected(&server, 0).await?;
    let mut old = server.listener(false).await?;
    a.close().await?;
    b.accepted().await?;
    let next = selected(&server, 1).await?;
    assert_ne!(first["generation"], next["generation"]);
    assert_eq!(next["upstream_usable"], false);
    let fixture = include_bytes!("../fixtures/audio/opus.ogg");
    let mut position = 0;
    let mut last = 0;
    while position < fixture.len() {
        last = position;
        let segments = usize::from(fixture[position + 26]);
        position += 27
            + segments
            + fixture[position + 27..position + 27 + segments]
                .iter()
                .map(|n| usize::from(*n))
                .sum::<usize>();
    }
    b.data(fixture[..last].to_vec()).await?;
    timeout(Duration::from_secs(2), async {
        loop {
            if selected(&server, 1).await?["upstream_usable"] == true {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    let mut bytes = Vec::new();
    timeout(Duration::from_secs(2), old.read_to_end(&mut bytes)).await??;
    assert!(bytes.is_empty());
    let mut fresh = TcpStream::connect(server.public).await?;
    fresh.write_all(b"GET /relay HTTP/1.0\r\n\r\n").await?;
    let head = String::from_utf8(read_head(&mut fresh).await?)?;
    assert!(head.contains("audio/ogg"));
    assert!(head.contains("Backup"));
    assert!(!head.contains("Primary"));
    let mut init = [0; 4];
    timeout(Duration::from_secs(2), fresh.read_exact(&mut init)).await??;
    assert_eq!(&init, b"OggS");
    let source = server.api("GET", "/api/sources/relay").await?.1;
    assert_eq!(source["codec"], "opus");
    server.stop().await?;
    a.stop().await?;
    b.stop().await
}

#[tokio::test]
async fn failover_source_delete_and_drain_do_not_try_backups() -> Result {
    for drain in [false, true] {
        let mut a = Upstream::start(STREAM_HEADERS, false).await?;
        let b = Upstream::start(STREAM_HEADERS, false).await?;
        let server = Harness::start(failover_config(vec![a.url(), b.url()])).await?;
        a.accepted().await?;
        let info = selected(&server, 0).await?;
        if drain {
            server.api("POST", "/api/server/drain").await?;
            a.close().await?;
            server.state("stopped").await?;
        } else {
            server
                .api(
                    "DELETE",
                    &format!("/api/sources/relay?generation={}", info["generation"]),
                )
                .await?;
            server.state("stopped").await?;
        }
        sleep(Duration::from_millis(100)).await;
        assert_eq!(b.count.load(Ordering::Relaxed), 0);
        assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 0);
        assert_eq!(
            relay_metric(&server, "relay_upstream_failures_total").await?,
            0
        );
        server.stop().await?;
        a.stop().await?;
        b.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn failover_structured_credentials_are_candidate_scoped_and_hidden() -> Result {
    struct Secrets(std::path::PathBuf);
    impl Drop for Secrets {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let mut id = [0; 8];
    getrandom::fill(&mut id)?;
    let files = Secrets(
        std::env::temp_dir().join(format!("quikcast-upstream-auth-{}", u64::from_le_bytes(id))),
    );
    std::fs::create_dir(&files.0)?;
    std::fs::write(files.0.join("a"), "primary-password")?;
    std::fs::write(files.0.join("b"), "backup-password\r\n")?;
    let mut a = Upstream::start(
        "HTTP/1.0 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
        false,
    )
    .await?;
    let mut b = Upstream::start(STREAM_HEADERS, false).await?;
    let mut settings = config(String::new());
    settings.relays[0].url = None;
    settings.relays[0].upstreams = Some(vec![
        quikcast::config::UpstreamConfig {
            url: a.url(),
            username: Some("primary-user".into()),
            secret_file: Some(files.0.join("a")),
        },
        quikcast::config::UpstreamConfig {
            url: b.url(),
            username: Some("backup-user".into()),
            secret_file: Some(files.0.join("b")),
        },
    ]);
    let server = Harness::start(settings).await?;
    let primary = String::from_utf8(a.accepted().await?)?;
    let backup = String::from_utf8(b.accepted().await?)?;
    let encode =
        |value: &str| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, value);
    let auth_a = encode("primary-user:primary-password");
    let auth_b = encode("backup-user:backup-password");
    assert!(primary.contains(&auth_a));
    assert!(!primary.contains(&auth_b));
    assert!(backup.contains(&auth_b));
    assert!(!backup.contains(&auth_a));
    let info = selected(&server, 1).await?.to_string();
    for hidden in [
        &auth_a,
        &auth_b,
        "primary-password",
        "backup-password",
        files.0.to_str().ok_or("path")?,
    ] {
        assert!(!info.contains(hidden));
    }
    server.stop().await?;
    a.stop().await?;
    b.stop().await
}

#[tokio::test]
async fn failover_eight_upstreams_only_current_owns_stream_resources() -> Result {
    let mut upstreams = Vec::new();
    for _ in 0..8 {
        upstreams.push(Upstream::start(STREAM_HEADERS, false).await?);
    }
    let server =
        Harness::start(failover_config(upstreams.iter().map(|u| u.url()).collect())).await?;
    upstreams[0].accepted().await?;
    let info = selected(&server, 0).await?;
    assert_eq!(info["upstream_count"], 8);
    assert_eq!(info["allocation_reservation_bytes"], 2 * 1024 * 1024);
    sleep(Duration::from_millis(100)).await;
    for backup in &upstreams[1..] {
        assert_eq!(backup.count.load(Ordering::Relaxed), 0);
    }
    let stats = server.api("GET", "/api/stats").await?.1;
    assert_eq!(stats["active_sources"], 1);
    assert_eq!(stats["source_connections_total"], 1);
    assert_eq!(relay_metric(&server, "relay_attempts_total").await?, 1);
    server.stop().await?;
    for upstream in upstreams {
        upstream.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn failover_last_backup_eof_backs_off_then_returns_to_primary() -> Result {
    let mut a = Upstream::start(STREAM_HEADERS, false).await?;
    let mut b = Upstream::start(STREAM_HEADERS, false).await?;
    let server = Harness::start(failover_config(vec![a.url(), b.url()])).await?;
    a.accepted().await?;
    let primary = selected(&server, 0).await?;
    a.close().await?;
    b.accepted().await?;
    let backup = selected(&server, 1).await?;
    assert_ne!(primary["generation"], backup["generation"]);
    b.close().await?;
    let waiting = server.state("backoff").await?;
    assert_eq!(waiting["retry_delay_ms"], 80);
    assert!(waiting["current_upstream_index"].is_null());
    a.accepted().await?;
    let restarted = selected(&server, 0).await?;
    assert_eq!(restarted["attempt_cycle"], 2);
    assert_ne!(restarted["generation"], backup["generation"]);
    assert_eq!(relay_metric(&server, "relay_failovers_total").await?, 1);
    assert_eq!(
        relay_metric(&server, "relay_upstream_failures_total").await?,
        2
    );
    server.stop().await?;
    a.stop().await?;
    b.stop().await
}

#[tokio::test]
async fn failover_shutdown_cancels_primary_without_starting_backup() -> Result {
    let mut a = Upstream::start(STREAM_HEADERS, false).await?;
    let b = Upstream::start(STREAM_HEADERS, false).await?;
    let server = Harness::start(failover_config(vec![a.url(), b.url()])).await?;
    a.accepted().await?;
    selected(&server, 0).await?;
    server.shutdown.cancel();
    a.close().await?;
    server.stop().await?;
    assert_eq!(b.count.load(Ordering::Relaxed), 0);
    a.stop().await?;
    b.stop().await
}

const FLAC: &[u8] = include_bytes!("../fixtures/flac/ffmpeg-native.flac");
#[tokio::test]
async fn native_flac_upstream_is_relayed_and_inspected() -> Result {
    let mut upstream =
        Upstream::start("HTTP/1.0 200 OK\r\nContent-Type: audio/flac\r\n\r\n", false).await?;
    let server = Harness::start(config(upstream.url())).await?;
    upstream.accepted().await?;
    server.state("connected").await?;
    for part in FLAC.chunks(4096) {
        upstream.data(part.to_vec()).await?;
    }
    let info = timeout(Duration::from_secs(3), async {
        loop {
            let (_, source) = server.api("GET", "/api/sources/relay").await?;
            if source["source"]["codec"] == "flac" || source["codec"] == "flac" {
                return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(source);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    let source = info.get("source").unwrap_or(&info);
    assert_eq!(source["sample_rate_hz"], 48000);
    let (_, relay) = server.api("GET", "/api/relays/relay").await?;
    assert_eq!(relay["state"], "connected");
    assert_eq!(relay["last_error"], serde_json::Value::Null);
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}
#[tokio::test]
async fn shoutcast_icy_status_upstream_is_relayed_exactly() -> Result {
    let mut upstream = Upstream::start(
        "ICY 200 OK\r\nicy-name: Old Radio\r\nContent-Type: audio/mpeg\r\n\r\n",
        false,
    )
    .await?;
    let server = Harness::start(config(upstream.url())).await?;
    upstream.accepted().await?;
    server.state("connected").await?;
    let mut listener = server.listener(false).await?;
    upstream.data(MP3[..4096].to_vec()).await?;
    let mut received = vec![0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut received)).await??;
    assert_eq!(received, MP3[..4096]);
    let (_, relay) = server.api("GET", "/api/relays/relay").await?;
    assert_eq!(relay["state"], "connected");
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}

// ---- HLS upstreams -----------------------------------------------------------

const PACKED: [&[u8]; 3] = [
    include_bytes!("../fixtures/hls-audio/packed-aac-0.aac"),
    include_bytes!("../fixtures/hls-audio/packed-aac-1.aac"),
    include_bytes!("../fixtures/hls-audio/packed-aac-2.aac"),
];
const TS: [&[u8]; 3] = [
    include_bytes!("../fixtures/hls/tone-0.ts"),
    include_bytes!("../fixtures/hls/tone-1.ts"),
    include_bytes!("../fixtures/hls/tone-2.ts"),
];
const FMP4: [&[u8]; 3] = [
    include_bytes!("../fixtures/hls-audio/aac-0.m4s"),
    include_bytes!("../fixtures/hls-audio/aac-1.m4s"),
    include_bytes!("../fixtures/hls-audio/aac-2.m4s"),
];
const FMP4_INIT: &[u8] = include_bytes!("../fixtures/hls-audio/aac-init.mp4");
const PLAYLIST: &str = "application/vnd.apple.mpegurl";
/// The ID3v2 tag the fixture generator puts in front of packed audio (63 + 10 bytes).
const ID3: usize = 73;

type Routes = std::collections::HashMap<String, (String, Vec<u8>)>;
/// A tiny HLS origin: static routes that tests can change while the relay runs.
struct HlsOrigin {
    address: SocketAddr,
    routes: Arc<std::sync::Mutex<Routes>>,
    seen: Arc<std::sync::Mutex<Vec<String>>>,
    authorized: Arc<std::sync::Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}
impl HlsOrigin {
    async fn start() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let routes: Arc<std::sync::Mutex<Routes>> = Default::default();
        let seen: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let authorized: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let (shared, log, with_auth) = (routes.clone(), seen.clone(), authorized.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (shared, log, with_auth) = (shared.clone(), log.clone(), with_auth.clone());
                tokio::spawn(async move {
                    let Ok(head) = read_head(&mut socket).await else {
                        return;
                    };
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let path = head
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .split('?')
                        .next()
                        .unwrap_or("/")
                        .to_owned();
                    if let Ok(mut log) = log.lock() {
                        log.push(path.clone());
                    }
                    if head.to_ascii_lowercase().contains("\r\nauthorization:")
                        && let Ok(mut with_auth) = with_auth.lock()
                    {
                        with_auth.push(path.clone());
                    }
                    let route = shared.lock().ok().and_then(|r| r.get(&path).cloned());
                    let response = match route {
                        Some((kind, body)) => {
                            let mut out = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .into_bytes();
                            out.extend_from_slice(&body);
                            out
                        }
                        None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec(),
                    };
                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Ok(Self {
            address,
            routes,
            seen,
            authorized,
            task,
        })
    }
    /// How many requests for `path` carried an Authorization header.
    fn authorized(&self, path: &str) -> usize {
        self.authorized
            .lock()
            .map_or(0, |log| log.iter().filter(|p| *p == path).count())
    }
    fn set(&self, path: &str, kind: &str, body: impl Into<Vec<u8>>) {
        if let Ok(mut routes) = self.routes.lock() {
            routes.insert(path.to_owned(), (kind.to_owned(), body.into()));
        }
    }
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }
    fn seen(&self, path: &str) -> usize {
        self.seen
            .lock()
            .map_or(0, |log| log.iter().filter(|p| *p == path).count())
    }
}
impl Drop for HlsOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn playlist(first: u64, target: u64, entries: &[(&str, Option<&str>)], end: bool) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
    );
    for (uri, map) in entries {
        if let Some(map) = map {
            text.push_str(&format!("#EXT-X-MAP:URI=\"{map}\"\n"));
        }
        text.push_str(&format!("#EXTINF:{target}.0,\n{uri}\n"));
    }
    if end {
        text.push_str("#EXT-X-ENDLIST\n");
    }
    text
}
async fn source_content_type(server: &Harness) -> Result<String> {
    timeout(Duration::from_secs(4), async {
        loop {
            let (_, source) = server.api("GET", "/api/sources/relay").await?;
            if let Some(kind) = source["content_type"].as_str() {
                return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(kind.to_owned());
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}

#[tokio::test]
async fn hls_packed_aac_is_followed_from_the_live_edge_and_unwrapped() -> Result {
    let origin = HlsOrigin::start().await?;
    for (n, data) in PACKED.iter().enumerate() {
        origin.set(&format!("/radio/seg{n}.aac"), "audio/aac", *data);
    }
    origin.set(
        "/radio/live.m3u8",
        PLAYLIST,
        playlist(
            0,
            1,
            &[("seg0.aac", None), ("seg1.aac", None), ("seg2.aac", None)],
            false,
        ),
    );
    let server = Harness::start(config(origin.url("/radio/live.m3u8"))).await?;
    server.state("connected").await?;
    assert_eq!(source_content_type(&server).await?, "audio/aac");
    // Joined near the live edge: the last two segments, not the whole window.
    assert_eq!(origin.seen("/radio/seg0.aac"), 0);
    assert!(origin.seen("/radio/seg1.aac") >= 1 && origin.seen("/radio/seg2.aac") >= 1);

    // A new segment appears; listeners receive it as plain ADTS, ID3 removed.
    let mut listener = server.listener(false).await?;
    origin.set("/radio/seg3.aac", "audio/aac", PACKED[0]);
    origin.set(
        "/radio/live.m3u8",
        PLAYLIST,
        playlist(
            1,
            1,
            &[("seg1.aac", None), ("seg2.aac", None), ("seg3.aac", None)],
            false,
        ),
    );
    let expected = &PACKED[0][ID3..];
    let mut received = vec![0; expected.len()];
    timeout(Duration::from_secs(5), listener.read_exact(&mut received)).await??;
    assert_eq!(received, expected);
    let (_, info) = server.api("GET", "/api/relays/relay").await?;
    assert_eq!(info["state"], "connected");
    assert!(info["audio_bytes_total"].as_u64().ok_or("audio")? >= expected.len() as u64);
    server.stop().await
}

#[tokio::test]
async fn hls_master_playlist_follows_the_highest_audio_variant_over_mpeg_ts() -> Result {
    let origin = HlsOrigin::start().await?;
    origin.set(
        "/m/master.m3u8",
        PLAYLIST,
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.2\"\nlow/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=320000,CODECS=\"mp4a.40.2\"\nhigh/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=640x360\nvideo/index.m3u8\n",
    );
    for variant in ["low", "high"] {
        origin.set(
            &format!("/m/{variant}/index.m3u8"),
            PLAYLIST,
            // Segments live one directory up: `..` must resolve correctly.
            playlist(
                7,
                1,
                &[
                    ("../ts/a.ts", None),
                    ("../ts/b.ts", None),
                    ("../ts/c.ts", None),
                ],
                false,
            ),
        );
    }
    for (name, data) in ["a", "b", "c"].iter().zip(TS) {
        origin.set(&format!("/m/ts/{name}.ts"), "video/mp2t", data);
    }
    let server = Harness::start(config(origin.url("/m/master.m3u8"))).await?;
    server.state("connected").await?;
    assert_eq!(source_content_type(&server).await?, "audio/aac");
    assert!(origin.seen("/m/high/index.m3u8") >= 1);
    assert_eq!(origin.seen("/m/low/index.m3u8"), 0);
    assert_eq!(origin.seen("/m/video/index.m3u8"), 0);
    let info = timeout(Duration::from_secs(4), async {
        loop {
            let (_, info) = server.api("GET", "/api/relays/relay").await?;
            if info["audio_bytes_total"].as_u64().unwrap_or(0) > 10_000 {
                return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(info);
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    assert_eq!(info["last_error"], serde_json::Value::Null);
    server.stop().await
}

#[tokio::test]
async fn hls_fragmented_mp4_aac_uses_its_initialization_section_once() -> Result {
    let origin = HlsOrigin::start().await?;
    origin.set("/f/init.mp4", "audio/mp4", FMP4_INIT);
    for (n, data) in FMP4.iter().enumerate() {
        origin.set(&format!("/f/{n}.m4s"), "audio/mp4", *data);
    }
    origin.set(
        "/f/live.m3u8",
        // A server that labels playlists as plain text is still detected by `.m3u8`.
        "text/plain",
        playlist(
            0,
            1,
            &[
                ("0.m4s", Some("init.mp4")),
                ("1.m4s", Some("init.mp4")),
                ("2.m4s", Some("init.mp4")),
            ],
            false,
        ),
    );
    let server = Harness::start(config(origin.url("/f/live.m3u8"))).await?;
    server.state("connected").await?;
    assert_eq!(source_content_type(&server).await?, "audio/aac");
    timeout(Duration::from_secs(4), async {
        loop {
            let (_, info) = server.api("GET", "/api/relays/relay").await?;
            if info["audio_bytes_total"].as_u64().unwrap_or(0) > 40_000 {
                return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(());
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    // Two segments pulled, one initialization fetch shared between them.
    assert_eq!(origin.seen("/f/init.mp4"), 1);
    server.stop().await
}

#[tokio::test]
async fn hls_end_of_list_encryption_and_missing_playlists_fail_the_attempt() -> Result {
    for (label, body, expected) in [
        (
            "ended",
            playlist(0, 1, &[("seg0.aac", None), ("seg1.aac", None)], true),
            "upstream_eof",
        ),
        (
            "encrypted",
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:1,\nseg0.aac\n".to_owned(),
            "unsupported_or_invalid_media",
        ),
        (
            "not-a-playlist",
            "<html>nope</html>".to_owned(),
            "unsupported_or_invalid_media",
        ),
    ] {
        let origin = HlsOrigin::start().await?;
        origin.set("/seg0.aac", "audio/aac", PACKED[0]);
        origin.set("/seg1.aac", "audio/aac", PACKED[1]);
        origin.set("/live.m3u8", PLAYLIST, body);
        let server = Harness::start(config(origin.url("/live.m3u8"))).await?;
        let info = server.state("backoff").await?;
        assert_eq!(info["last_failure"], expected, "{label}");
        server.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn hls_credentials_go_to_the_playlist_origin_and_never_to_segment_hosts() -> Result {
    struct SecretFile(std::path::PathBuf);
    impl Drop for SecretFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let file = SecretFile(std::env::temp_dir().join(format!(
        "quikcast-hls-auth-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    )));
    std::fs::write(&file.0, b"hls-password\n")?;
    let origin = HlsOrigin::start().await?;
    let cdn = HlsOrigin::start().await?;
    let mut entries = Vec::new();
    for (n, data) in PACKED.iter().enumerate() {
        cdn.set(&format!("/cdn/{n}.aac"), "audio/aac", *data);
        entries.push(cdn.url(&format!("/cdn/{n}.aac")));
    }
    let list: Vec<(&str, Option<&str>)> = entries.iter().map(|u| (u.as_str(), None)).collect();
    origin.set("/live.m3u8", PLAYLIST, playlist(0, 1, &list, false));
    let mut settings = config(origin.url("/live.m3u8"));
    settings.relays[0].username = Some("listener".into());
    settings.relays[0].secret_file = Some(file.0.clone());
    let server = Harness::start(settings).await?;
    server.state("connected").await?;
    timeout(Duration::from_secs(4), async {
        while cdn.seen("/cdn/2.aac") == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    // The playlist host was authenticated; the segment host never saw the credential.
    assert!(origin.authorized("/live.m3u8") >= 1);
    for n in 0..3 {
        assert_eq!(cdn.authorized(&format!("/cdn/{n}.aac")), 0);
    }
    let info = server.api("GET", "/api/relays/relay").await?.1.to_string();
    assert!(!info.contains("hls-password"));
    server.stop().await
}

#[tokio::test]
async fn on_demand_relay_connects_for_listeners_and_disconnects_when_idle() -> Result {
    let mut upstream = Upstream::start(
        "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nTransfer-Encoding: chunked\r\n\r\n",
        true,
    )
    .await?;
    let mut settings = config(upstream.url());
    settings.relays[0].on_demand = true;
    settings.relays[0].wake_wait_ms = 1500;
    settings.relays[0].idle_timeout_ms = 1500;
    let server = Harness::start(settings).await?;
    let info = server.state("stopped").await?;
    assert_eq!(info["stopped_reason"], "idle");
    sleep(Duration::from_millis(300)).await;
    assert_eq!(upstream.count.load(Ordering::Relaxed), 0);
    // The first listener wakes the relay and waits for audio.
    let public = server.public;
    let waiting = tokio::spawn(async move {
        let mut stream = TcpStream::connect(public).await?;
        stream
            .write_all(b"GET /relay HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await?;
        let headers = read_head(&mut stream).await?;
        Result::Ok((stream, headers))
    });
    upstream.accepted().await?;
    let (mut listener, headers) = waiting.await??;
    assert!(headers.starts_with(b"HTTP/1.0 200"));
    upstream.data(MP3[..4096].to_vec()).await?;
    let mut received = vec![0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut received)).await??;
    assert_eq!(received, MP3[..4096]);
    // Still connected while someone listens, longer than the idle timeout.
    sleep(Duration::from_millis(2200)).await;
    assert_eq!(server.state("connected").await?["state"], "connected");
    drop(listener);
    let info = timeout(Duration::from_secs(6), async {
        loop {
            let (_, info) = server.api("GET", "/api/relays/relay").await?;
            if info["stopped_reason"] == "idle" && info["state"] == "stopped" {
                return Result::Ok(info);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(info["desired_running"], false);
    server.stop().await?;
    upstream.stop().await?;
    Ok(())
}
