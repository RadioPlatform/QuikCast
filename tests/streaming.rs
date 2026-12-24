use base64::{Engine, engine::general_purpose::STANDARD};
use quikcast::{
    config::{Config, MountConfig},
    metrics::Metrics,
    server::Server,
};
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SECRET: &str = "0123456789abcdef-machine-credential";
const AUDIO: &[u8] = include_bytes!("../fixtures/audio/tone.mp3");

struct TestServer {
    address: SocketAddr,
    admin: SocketAddr,
    metrics: Arc<Metrics>,
    shutdown: CancellationToken,
    task: Option<JoinHandle<Result<(), quikcast::error::Error>>>,
}
impl TestServer {
    async fn start(mut config: Config) -> TestResult<Self> {
        config.listen = ([127, 0, 0, 1], 0).into();
        config.admin_listen = ([127, 0, 0, 1], 0).into();
        let bound = Server::new(config)?.bind().await?;
        let address = bound.address()?;
        let admin = bound.admin_address()?;
        let metrics = bound.metrics();
        let shutdown = bound.shutdown_token();
        // The test explicitly owns, cancels, and joins this server task.
        let task = tokio::spawn(bound.run());
        Ok(Self {
            address,
            admin,
            metrics,
            shutdown,
            task: Some(task),
        })
    }
    async fn stop(mut self) -> TestResult {
        self.shutdown.cancel();
        let task = self.task.take().ok_or("server task already joined")?;
        timeout(Duration::from_secs(3), task).await???;
        assert_eq!(metric(&self.metrics, "active_sources"), 0);
        assert_eq!(metric(&self.metrics, "active_listeners"), 0);
        assert_eq!(metric(&self.metrics, "retained_audio_allocation_bytes"), 0);
        Ok(())
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        // A failed assertion still cancels the owned server; runtime teardown
        // aborts its supervised children. Successful tests explicitly join it.
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn config() -> Config {
    let mut config = Config::default();
    config.limits.max_connections = 64;
    config.limits.max_handshakes = 16;
    config.limits.max_listeners = 32;
    config.limits.listeners_per_mount = 32;
    config.limits.join_bytes = 0;
    config.limits.header_timeout_ms = 300;
    config.limits.source_timeout_ms = 2000;
    config.limits.write_timeout_ms = 1000;
    config.limits.shutdown_timeout_ms = 1000;
    config.mounts = vec![
        MountConfig {
            path: "/station.mp3".into(),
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
        },
        MountConfig {
            path: "/other.mp3".into(),
            fallback: None,
            username: "source".into(),
            secret: Some(format!("{SECRET}-other")),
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
        },
    ];
    config
}
fn auth(secret: &str) -> String {
    STANDARD.encode(format!("source:{secret}"))
}
fn source_head(method: &str, version: &str, extra: &str) -> String {
    format!(
        "{method} /station.mp3 {version}\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\nIce-Name: Test Station\r\nIce-Audio-Info: bitrate=128;samplerate=44100;channels=2\r\n{extra}\r\n",
        auth(SECRET)
    )
}
async fn head(socket: &mut TcpStream) -> TestResult<Vec<u8>> {
    timeout(Duration::from_secs(2), async {
        let mut response = Vec::new();
        loop {
            let mut byte = [0];
            socket.read_exact(&mut byte).await?;
            response.push(byte[0]);
            if response.ends_with(b"\r\n\r\n") {
                return Ok(response);
            }
            if response.len() > 16384 {
                return Err("response head too large".into());
            }
        }
    })
    .await?
}
async fn source(server: &TestServer, method: &str, version: &str) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.address).await?;
    socket
        .write_all(source_head(method, version, "").as_bytes())
        .await?;
    let response = head(&mut socket).await?;
    assert!(response.starts_with(b"HTTP/1.0 200 OK"));
    Ok(socket)
}
async fn listener(server: &TestServer) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.address).await?;
    socket
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let response = String::from_utf8(head(&mut socket).await?)?;
    assert!(response.starts_with("HTTP/1.0 200 OK"), "{response}");
    assert!(response.to_lowercase().contains("content-type: audio/mpeg"));
    assert!(response.to_lowercase().contains("icy-name: test station"));
    assert!(response.to_lowercase().contains("icy-br: 128"));
    assert!(!response.to_lowercase().contains("icy-metaint:"));
    assert!(!response.to_lowercase().contains("transfer-encoding:"));
    Ok(socket)
}
fn metric(metrics: &Metrics, name: &str) -> u64 {
    metrics
        .render(true)
        .lines()
        .find_map(|line| {
            line.strip_prefix(&format!("{name} "))
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or(0)
}
async fn until(mut check: impl FnMut() -> bool) -> TestResult {
    timeout(Duration::from_secs(3), async {
        while !check() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    Ok(())
}
async fn request(address: SocketAddr, bytes: &[u8]) -> TestResult<Vec<u8>> {
    let mut socket = TcpStream::connect(address).await?;
    socket.write_all(bytes).await?;
    let mut response = Vec::new();
    timeout(Duration::from_secs(2), socket.read_to_end(&mut response)).await??;
    Ok(response)
}

#[tokio::test]
async fn raw_mp3_fanout_disconnect_reconnect_and_private_metrics() -> TestResult {
    let server = TestServer::start(config()).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut first = listener(&server).await?;
    let mut second = listener(&server).await?;
    for part in AUDIO.chunks(4096) {
        encoder.write_all(part).await?;
        let mut a = vec![0; part.len()];
        let mut b = vec![0; part.len()];
        timeout(Duration::from_secs(2), first.read_exact(&mut a)).await??;
        timeout(Duration::from_secs(2), second.read_exact(&mut b)).await??;
        assert_eq!(a, part);
        assert_eq!(b, part);
    }
    assert_eq!(
        metric(&server.metrics, "bytes_served_total"),
        2 * AUDIO.len() as u64
    );
    let duplicate = request(
        server.address,
        source_head("SOURCE", "ICE/1.0", "").as_bytes(),
    )
    .await?;
    assert!(duplicate.starts_with(b"HTTP/1.0 409"));
    drop(second);
    drop(encoder);
    let mut end = Vec::new();
    timeout(Duration::from_secs(2), first.read_to_end(&mut end)).await??;
    until(|| {
        metric(&server.metrics, "active_sources") == 0
            && metric(&server.metrics, "active_listeners") == 0
    })
    .await?;
    let mut reconnected = source(&server, "SOURCE", "ICE/1.0").await?;
    let mut reader = listener(&server).await?;
    reconnected.write_all(AUDIO).await?;
    let mut received = vec![0; AUDIO.len()];
    timeout(Duration::from_secs(2), reader.read_exact(&mut received)).await??;
    assert_eq!(received, AUDIO);
    let public_metrics = request(
        server.address,
        b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(public_metrics.starts_with(b"HTTP/1.1 404"));
    let metrics = request(
        server.admin,
        b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(String::from_utf8(metrics)?.contains("source_connections_total 2\n"));
    server.stop().await
}

#[tokio::test]
async fn custom_headers_apply_globally_and_per_mount() -> TestResult {
    let mut settings = config();
    settings.headers = [
        ("Access-Control-Allow-Origin", "*"),
        ("X-Station", "global"),
        ("Cache-Control", "no-cache"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .into();
    settings.mounts[0].headers = [("X-Station", "station"), ("X-Mount-Only", "yes")]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
    let server = TestServer::start(settings).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    // The source's own response is not a listener response: global headers only.
    let mut socket = TcpStream::connect(server.address).await?;
    socket
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let response = String::from_utf8(head(&mut socket).await?)?.to_lowercase();
    assert!(response.starts_with("http/1.0 200 ok"), "{response}");
    assert!(response.contains("access-control-allow-origin: *\r\n"));
    // The mount's value replaces the global one, and a custom value replaces Quikcast's.
    assert!(response.contains("x-station: station\r\n"));
    assert!(!response.contains("x-station: global"));
    assert!(response.contains("x-mount-only: yes\r\n"));
    assert!(response.contains("cache-control: no-cache\r\n"));
    assert!(!response.contains("no-cache, no-store"));
    assert!(response.contains("content-type: audio/mpeg\r\n"));
    encoder.write_all(&AUDIO[..4096]).await?;
    let mut audio = vec![0; 4096];
    timeout(Duration::from_secs(2), socket.read_exact(&mut audio)).await??;
    assert_eq!(audio, &AUDIO[..4096]);
    // Another mount and an error response get the global headers only.
    for path in ["/other.mp3", "/missing.mp3"] {
        let response = String::from_utf8(
            request(
                server.address,
                format!("HEAD {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes(),
            )
            .await?,
        )?
        .to_lowercase();
        assert!(response.contains("x-station: global\r\n"), "{response}");
        assert!(!response.contains("x-mount-only"), "{response}");
    }
    // The administration listener never carries them.
    let admin = String::from_utf8(
        request(
            server.admin,
            b"GET /health/live HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await?,
    )?
    .to_lowercase();
    assert!(admin.starts_with("http/1.1 200"), "{admin}");
    assert!(!admin.contains("x-station"));
    drop(socket);
    drop(encoder);
    server.stop().await
}

#[tokio::test]
async fn framed_put_expect_streams_before_completion_and_decodes_chunked() -> TestResult {
    for chunked in [false, true] {
        let server = TestServer::start(config()).await?;
        let mut encoder = TcpStream::connect(server.address).await?;
        let framing = if chunked {
            "Transfer-Encoding: chunked\r\n".to_owned()
        } else {
            format!("Content-Length: {}\r\n", AUDIO.len() + 1)
        };
        encoder
            .write_all(
                source_head(
                    "PUT",
                    "HTTP/1.1",
                    &format!("Expect: 100-continue\r\n{framing}"),
                )
                .as_bytes(),
            )
            .await?;
        assert!(
            head(&mut encoder)
                .await?
                .starts_with(b"HTTP/1.1 100 Continue")
        );
        let mut a = listener(&server).await?;
        let mut b = listener(&server).await?;
        for part in AUDIO.chunks(3000) {
            if chunked {
                encoder
                    .write_all(format!("{:x}\r\n", part.len()).as_bytes())
                    .await?;
            }
            encoder.write_all(part).await?;
            if chunked {
                encoder.write_all(b"\r\n").await?;
            }
            for reader in [&mut a, &mut b] {
                let mut received = vec![0; part.len()];
                timeout(Duration::from_secs(2), reader.read_exact(&mut received)).await??;
                assert_eq!(received, part);
            }
        }
        if chunked {
            encoder.write_all(b"0\r\n\r\n").await?;
        } else {
            encoder.write_all(b"x").await?;
        }
        assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.1 200 OK"));
        until(|| metric(&server.metrics, "active_sources") == 0).await?;
        server.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn overread_and_raw_expect_preserve_initial_audio() -> TestResult {
    let mut options = config();
    options.limits.join_bytes = 64 * 1024;
    let server = TestServer::start(options).await?;
    let mut encoder = TcpStream::connect(server.address).await?;
    let mut first = source_head("PUT", "HTTP/1.1", "Expect: 100-continue\r\n").into_bytes();
    first.extend_from_slice(AUDIO);
    encoder.write_all(&first).await?;
    assert!(
        head(&mut encoder)
            .await?
            .starts_with(b"HTTP/1.1 100 Continue")
    );
    assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.0 200 OK"));
    until(|| metric(&server.metrics, "bytes_ingested_total") == AUDIO.len() as u64).await?;
    let mut reader = listener(&server).await?;
    let mut audio = vec![0; AUDIO.len()];
    timeout(Duration::from_secs(2), reader.read_exact(&mut audio)).await??;
    assert_eq!(audio, AUDIO);
    server.stop().await
}

#[tokio::test]
async fn hostile_requests_and_failed_auth_do_not_claim_or_damage_mounts() -> TestResult {
    let server = TestServer::start(config()).await?;
    for extra in [
        "",
        "Expect: 100-continue\r\nContent-Length: 10\r\n",
        "Expect: 100-continue\r\nTransfer-Encoding: chunked\r\n",
    ] {
        let request_bytes = format!(
            "PUT /station.mp3 HTTP/1.1\r\nHost: localhost\r\nContent-Type: audio/mpeg\r\n{extra}\r\n"
        );
        let response = request(server.address, request_bytes.as_bytes()).await?;
        assert!(String::from_utf8_lossy(&response).contains(" 401 "));
        assert!(!String::from_utf8_lossy(&response).contains("100 Continue"));
        assert_eq!(metric(&server.metrics, "active_sources"), 0);
    }
    let malformed = [
        b"PUT /station.mp3 HTTP/1.1\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n"
            .as_slice(),
        b"GET /%2e%2e/secret HTTP/1.1\r\nHost: x\r\n\r\n".as_slice(),
        b"PUT /station.mp3 HTTP/1.1\r\nContent-Length: 3\r\ncontent-length: 3\r\n\r\n".as_slice(),
    ];
    let mut good = source(&server, "SOURCE", "HTTP/1.0").await?;
    let mut reader = listener(&server).await?;
    for bytes in malformed {
        assert!(
            request(server.address, bytes)
                .await?
                .starts_with(b"HTTP/1.0 400")
        );
    }
    let bad_codec = source_head("PUT", "HTTP/1.1", "")
        .replace("audio/mpeg", "audio/unknown")
        .replace("/station.mp3", "/other.mp3")
        .replace(&auth(SECRET), &auth(&format!("{SECRET}-other")));
    assert!(
        request(server.address, bad_codec.as_bytes())
            .await?
            .starts_with(b"HTTP/1.0 415")
    );
    good.write_all(AUDIO).await?;
    let mut audio = vec![0; AUDIO.len()];
    timeout(Duration::from_secs(2), reader.read_exact(&mut audio)).await??;
    assert_eq!(audio, AUDIO);
    let head_response = request(
        server.address,
        b"HEAD /station.mp3 HTTP/1.1\r\nHost: x\r\n\r\n",
    )
    .await?;
    assert!(head_response.ends_with(b"\r\n\r\n"));
    assert_eq!(metric(&server.metrics, "active_listeners"), 1);
    server.stop().await
}

#[tokio::test]
async fn header_limits_timeout_and_shutdown_terminate_owned_connections() -> TestResult {
    let server = TestServer::start(config()).await?;
    let mut incomplete = TcpStream::connect(server.address).await?;
    incomplete.write_all(b"GET / HTTP/1.1\r\n").await?;
    assert!(head(&mut incomplete).await?.starts_with(b"HTTP/1.0 408"));
    let mut oversized = b"GET / HTTP/1.1\r\nX-Large: ".to_vec();
    oversized.extend(vec![b'a'; 17000]);
    let mut oversized_socket = TcpStream::connect(server.address).await?;
    oversized_socket.write_all(&oversized).await?;
    // A close with unread request bytes may reset TCP; validate the bounded response head.
    assert!(
        head(&mut oversized_socket)
            .await?
            .starts_with(b"HTTP/1.0 431")
    );
    let _source = source(&server, "PUT", "HTTP/1.1").await?;
    let _reader = listener(&server).await?;
    server.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_socket_does_not_backpressure_source_or_healthy_listener() -> TestResult {
    let mut options = config();
    options.limits.ring_bytes = 512 * 1024;
    options.limits.ring_entries = 128;
    let server = TestServer::start(options).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let socket = TcpSocket::new_v4()?;
    socket.set_recv_buffer_size(1024)?;
    let mut stopped = socket.connect(server.address).await?;
    stopped
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: x\r\nIcy-MetaData: 1\r\n\r\n")
        .await?;
    let stopped_head = head(&mut stopped).await?;
    assert!(stopped_head.starts_with(b"HTTP/1.0 200"));
    assert!(
        String::from_utf8_lossy(&stopped_head)
            .to_lowercase()
            .contains("icy-metaint: 16000")
    );
    update_title(&server, "song=Stalled+listener+title", SECRET).await?;
    let mut healthy = listener(&server).await?;
    let received = Arc::new(AtomicU64::new(0));
    let received_task = received.clone();
    let reader_task = tokio::spawn(async move {
        let mut buffer = [0_u8; 16384];
        loop {
            let n = healthy.read(&mut buffer).await?;
            if n == 0 {
                break;
            }
            received_task.fetch_add(n as u64, Ordering::Relaxed);
        }
        Ok::<_, std::io::Error>(())
    });
    let payload = vec![0x55; 8192];
    let total = payload.len() * 1024;
    for _ in 0..1024 {
        encoder.write_all(&payload).await?;
        sleep(Duration::from_millis(1)).await;
    }
    until(|| {
        metric(&server.metrics, "bytes_ingested_total") == total as u64
            && received.load(Ordering::Relaxed) == total as u64
    })
    .await?;
    assert!(metric(&server.metrics, "slow_consumers_total") >= 1);
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    assert!(metric(&server.metrics, "retained_audio_allocation_bytes") <= 512 * 1024 + 32768);
    server.stop().await?;
    timeout(Duration::from_secs(2), reader_task).await???;
    Ok(())
}

#[tokio::test]
async fn idle_listener_disconnect_and_capacity_release() -> TestResult {
    let mut options = config();
    options.limits.max_listeners = 1;
    options.limits.listeners_per_mount = 1;
    let server = TestServer::start(options).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let reader = listener(&server).await?;
    let rejected = request(
        server.address,
        b"GET /station.mp3 HTTP/1.1\r\nHost: x\r\n\r\n",
    )
    .await?;
    assert!(String::from_utf8_lossy(&rejected).contains(" 503 "));
    drop(reader);
    until(|| metric(&server.metrics, "active_listeners") == 0).await?;
    let _replacement = listener(&server).await?;
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    server.stop().await
}

#[tokio::test]
async fn malformed_chunked_source_is_isolated_and_idle_source_expires() -> TestResult {
    let mut options = config();
    options.limits.source_timeout_ms = 600;
    let server = TestServer::start(options).await?;
    let mut healthy = source(&server, "PUT", "HTTP/1.1").await?;
    let mut reader = listener(&server).await?;
    let mut bad = TcpStream::connect(server.address).await?;
    let headers = source_head(
        "PUT",
        "HTTP/1.1",
        "Expect: 100-continue\r\nTransfer-Encoding: chunked\r\n",
    )
    .replace("/station.mp3", "/other.mp3")
    .replace(&auth(SECRET), &auth(&format!("{SECRET}-other")));
    bad.write_all(headers.as_bytes()).await?;
    assert!(head(&mut bad).await?.starts_with(b"HTTP/1.1 100"));
    bad.write_all(b"invalid-size\r\n").await?;
    assert!(head(&mut bad).await?.starts_with(b"HTTP/1.1 400"));
    healthy.write_all(AUDIO).await?;
    let mut audio = vec![0; AUDIO.len()];
    timeout(Duration::from_secs(2), reader.read_exact(&mut audio)).await??;
    assert_eq!(audio, AUDIO);
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    until(|| metric(&server.metrics, "active_sources") == 0).await?;
    let _replacement = source(&server, "SOURCE", "HTTP/1.0").await?;
    server.stop().await
}

async fn icy_listener(server: &TestServer, negotiation: &str) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.address).await?;
    socket.write_all(format!("GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\nIcy-MetaData: {negotiation}\r\n\r\n").as_bytes()).await?;
    let response = String::from_utf8(head(&mut socket).await?)?;
    assert!(response.starts_with("HTTP/1.0 200 OK"));
    assert_eq!(
        response.to_lowercase().contains("icy-metaint: 16000"),
        negotiation == "1"
    );
    Ok(socket)
}

async fn update_title(server: &TestServer, query: &str, secret: &str) -> TestResult<Vec<u8>> {
    request(server.address, format!("GET /api/metadata?mount=%2Fstation.mp3&mode=updinfo&{query} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\n\r\n", auth(secret)).as_bytes()).await
}

async fn icecast_admin_request(
    server: &TestServer,
    path: &str,
    query: &str,
    secret: &str,
) -> TestResult<Vec<u8>> {
    request(
        server.address,
        format!(
            "GET {path}?{query} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\n\r\n",
            auth(secret)
        )
        .as_bytes(),
    )
    .await
}

#[tokio::test]
async fn icecast_admin_metadata_aliases_match_api_metadata() -> TestResult {
    let server = TestServer::start(config()).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut reader = icy_listener(&server, "1").await?;
    let mut plain = icy_listener(&server, "0").await?;
    assert_eq!(
        read_icy_interval(&mut encoder, &mut reader, &mut plain, 0).await?,
        b"StreamTitle='';\0"
    );
    for (index, (path, query, title)) in [
        (
            "/admin/metadata",
            "mount=%2Fstation.mp3&mode=updinfo&song=Alias+Title",
            "Alias Title",
        ),
        (
            "/admin/metadata.xsl",
            "mode=updinfo&mount=%2Fstation.mp3&song=Legacy+Title",
            "Legacy Title",
        ),
        (
            "/admin/metadata",
            "mount=%2Fstation.mp3&mode=updinfo&song=Beyonc%E9&charset=ISO-8859-1",
            "Beyoncé",
        ),
        (
            "/admin/metadata",
            "mount=%2Fstation.mp3&mode=updinfo&artist=Artist&title=Title",
            "Artist - Title",
        ),
        // AzuraCast joins artists with "; ", encoded or not; it is served unchanged.
        (
            "/admin/metadata",
            "mount=%2Fstation.mp3&mode=updinfo&song=Aso%3B+Khadisma+-+Little+Windy",
            "Aso; Khadisma - Little Windy",
        ),
        (
            "/admin/metadata.xsl",
            "mount=%2Fstation.mp3&mode=updinfo&song=M+e+a+d+o+w;+Drxnk;+Satyr+-+Leaves",
            "M e a d o w; Drxnk; Satyr - Leaves",
        ),
        (
            "/admin/metadata",
            "mount=%2Fstation.mp3&mode=updinfo&artist=Odd+Panda;+Hikari&title=Idyllic+Delight",
            "Odd Panda; Hikari - Idyllic Delight",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let response = icecast_admin_request(&server, path, query, SECRET).await?;
        assert!(response.starts_with(b"HTTP/1.1 200"), "{path} {query}");
        assert!(response.windows(18).any(|w| w == b"<return>1</return>"));
        let seed = u8::try_from(index + 1)?;
        let metadata = read_icy_interval(&mut encoder, &mut reader, &mut plain, seed).await?;
        let expected = format!("StreamTitle='{title}';");
        assert!(metadata.starts_with(expected.as_bytes()));
    }
    for path in ["/admin/metadata", "/admin/metadata.xsl"] {
        let ok = "mount=%2Fstation.mp3&mode=updinfo&song=Denied";
        let denied = icecast_admin_request(&server, path, ok, "wrong-machine-secret").await?;
        assert!(denied.starts_with(b"HTTP/1.1 401"));
        let anonymous = request(
            server.address,
            format!("GET {path}?{ok} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes(),
        )
        .await?;
        assert!(anonymous.starts_with(b"HTTP/1.1 401"));
        let unknown = icecast_admin_request(
            &server,
            path,
            "mount=%2Fnope.mp3&mode=updinfo&song=x",
            SECRET,
        )
        .await?;
        assert!(unknown.starts_with(b"HTTP/1.1 404"));
        let missing_mode =
            icecast_admin_request(&server, path, "mount=%2Fstation.mp3&song=x", SECRET).await?;
        assert!(missing_mode.starts_with(b"HTTP/1.1 400"));
        let post = request(
            server.address,
            format!("POST {path}?{ok} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n").as_bytes(),
        )
        .await?;
        assert!(post.starts_with(b"HTTP/1.1 405"));
    }
    // Other admin paths stay unrouted, and the alias is not served on the admin listener.
    for path in [
        "/admin",
        "/admin/stats",
        "/admin/metadata.xml",
        "/admin/listclients",
    ] {
        let reply = icecast_admin_request(
            &server,
            path,
            "mount=%2Fstation.mp3&mode=updinfo&song=x",
            SECRET,
        )
        .await?;
        assert!(reply.starts_with(b"HTTP/1.1 404"), "{path}");
    }
    let on_admin = request(server.admin, format!("GET /admin/metadata?mount=%2Fstation.mp3&mode=updinfo&song=x HTTP/1.1\r\nHost: x\r\nAuthorization: Basic {}\r\n\r\n", auth(SECRET)).as_bytes()).await?;
    assert!(on_admin.starts_with(b"HTTP/1.1 404"));
    drop((encoder, reader, plain));
    server.stop().await
}

async fn read_icy_interval(
    encoder: &mut TcpStream,
    reader: &mut TcpStream,
    plain: &mut TcpStream,
    seed: u8,
) -> TestResult<Vec<u8>> {
    let audio: Vec<u8> = (0..16000).map(|i| (i as u8).wrapping_add(seed)).collect();
    // Deliberately irregular source writes cross both ingress and ICY boundaries.
    for chunk in audio.chunks(997) {
        encoder.write_all(chunk).await?;
    }
    let mut received = vec![0; 16000];
    timeout(Duration::from_secs(2), reader.read_exact(&mut received)).await??;
    assert_eq!(received, audio);
    timeout(Duration::from_secs(2), plain.read_exact(&mut received)).await??;
    assert_eq!(received, audio);
    let units = timeout(Duration::from_secs(2), reader.read_u8()).await??;
    let mut metadata = vec![0; usize::from(units) * 16];
    timeout(Duration::from_secs(2), reader.read_exact(&mut metadata)).await??;
    Ok(metadata)
}

#[tokio::test]
async fn icy_titles_authentication_clearing_and_generation_reset() -> TestResult {
    let server = TestServer::start(config()).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut reader = icy_listener(&server, "1").await?;
    let mut plain = icy_listener(&server, "0").await?;
    let headers = request(
        server.address,
        b"HEAD /station.mp3 HTTP/1.1\r\nHost: x\r\nIcy-MetaData: 1\r\n\r\n",
    )
    .await?;
    assert!(
        String::from_utf8_lossy(&headers)
            .to_lowercase()
            .contains("icy-metaint: 16000")
    );
    assert_eq!(metric(&server.metrics, "active_listeners"), 2);
    let duplicate = request(
        server.address,
        b"GET /station.mp3 HTTP/1.1\r\nHost: x\r\nIcy-MetaData: 1\r\nIcy-MetaData: 0\r\n\r\n",
    )
    .await?;
    assert!(duplicate.starts_with(b"HTTP/1.0 400"));
    let unauthenticated = request(server.address, b"GET /api/metadata?mount=%2Fstation.mp3&mode=updinfo&song=Denied HTTP/1.1\r\nHost: x\r\n\r\n").await?;
    assert!(unauthenticated.starts_with(b"HTTP/1.1 401"));
    let old_route = request(server.address, b"GET /admin/listclients?mount=%2Fstation.mp3&mode=updinfo&song=Old HTTP/1.1\r\nHost: x\r\n\r\n").await?;
    assert!(old_route.starts_with(b"HTTP/1.1 404"));
    let raw_put = request(
        server.address,
        b"PUT /api/metadata HTTP/1.1\r\nHost: x\r\n\r\n",
    )
    .await?;
    assert!(raw_put.starts_with(b"HTTP/1.1 405"));
    for method in ["HEAD", "POST", "PUT"] {
        let reply = request(server.address, format!("{method} /api/metadata?mount=%2Fstation.mp3&mode=updinfo&song=Denied HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n").as_bytes()).await?;
        assert!(reply.starts_with(b"HTTP/1.1 405"));
        assert!(String::from_utf8_lossy(&reply).contains("allow: GET\r\n"));
    }
    assert_eq!(
        read_icy_interval(&mut encoder, &mut reader, &mut plain, 0).await?,
        b"StreamTitle='';\0"
    );
    assert!(
        read_icy_interval(&mut encoder, &mut reader, &mut plain, 1)
            .await?
            .is_empty()
    );
    let response = update_title(&server, "song=Beyonc%C3%A9%27s+%5C+Mix", SECRET).await?;
    assert!(response.starts_with(b"HTTP/1.1 200"));
    assert!(response.windows(18).any(|w| w == b"<return>1</return>"));
    let metadata = read_icy_interval(&mut encoder, &mut reader, &mut plain, 2).await?;
    assert_eq!(
        metadata.split(|b| *b == 0).next(),
        Some("StreamTitle='Beyoncé's \\ Mix';".as_bytes())
    );
    let denied = update_title(&server, "song=Denied", "wrong-machine-secret").await?;
    assert!(denied.starts_with(b"HTTP/1.1 401"));
    let cross = request(server.address, format!("GET /api/metadata?mount=%2Fother.mp3&mode=updinfo&song=Cross HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\n\r\n",auth(SECRET)).as_bytes()).await?;
    assert!(cross.starts_with(b"HTTP/1.1 401"));
    for query in [
        "song=A%00B",
        "song=A%0AB",
        "song=%FF",
        "song=%ZZ",
        "song=A&song=B",
        "song=x&charset=no-such-charset",
        "song=x&charset=utf-16le",
    ] {
        assert!(
            update_title(&server, query, SECRET)
                .await?
                .starts_with(b"HTTP/1.1 400")
        );
    }
    assert!(
        read_icy_interval(&mut encoder, &mut reader, &mut plain, 3)
            .await?
            .is_empty()
    );
    update_title(&server, "artist=Artist&title=Title", SECRET).await?;
    let fields = read_icy_interval(&mut encoder, &mut reader, &mut plain, 4).await?;
    assert!(fields.starts_with(b"StreamTitle='Artist - Title';"));
    update_title(&server, "song=&artist=Ignored&title=Ignored", SECRET).await?;
    assert_eq!(
        read_icy_interval(&mut encoder, &mut reader, &mut plain, 5).await?,
        b"StreamTitle='';\0"
    );
    let long = format!("song={}", "x".repeat(1024));
    update_title(&server, &long, SECRET).await?;
    let maximum = read_icy_interval(&mut encoder, &mut reader, &mut plain, 6).await?;
    assert_eq!(maximum.len(), 1040);
    assert_eq!(&maximum[13..1037], vec![b'x'; 1024]);
    assert!(
        update_title(&server, &format!("song={}", "x".repeat(1025)), SECRET)
            .await?
            .starts_with(b"HTTP/1.1 400")
    );
    // ";" is part of the value, raw or as %3B, and is served unchanged. Only the ";"
    // of "';" becomes ",", so the title cannot end the field early.
    // Titles differ so each update is sent: an unchanged title sends no block.
    for (seed, query, title) in [
        (
            8,
            "song=Aso;+Khadisma+-+Little+Windy",
            "Aso; Khadisma - Little Windy",
        ),
        (
            9,
            "song=Odd+Panda%3B+Hikari+-+Idyllic+Delight",
            "Odd Panda; Hikari - Idyllic Delight",
        ),
        (
            10,
            "song=Bustin%27%3B+Someone+-+Song",
            "Bustin', Someone - Song",
        ),
        (
            11,
            "song=a';StreamUrl='https://x.test/",
            "a',StreamUrl='https://x.test/",
        ),
    ] {
        let response = update_title(&server, query, SECRET).await?;
        assert!(response.starts_with(b"HTTP/1.1 200"), "{query}");
        let metadata = read_icy_interval(&mut encoder, &mut reader, &mut plain, seed).await?;
        let expected = format!("StreamTitle='{title}';");
        assert_eq!(
            metadata.split(|b| *b == 0).next(),
            Some(expected.as_bytes())
        );
    }
    let long = format!("song={}", ";".repeat(1024));
    update_title(&server, &long, SECRET).await?;
    let maximum = read_icy_interval(&mut encoder, &mut reader, &mut plain, 12).await?;
    assert_eq!(maximum.len(), 1040);
    assert_eq!(&maximum[13..1037], vec![b';'; 1024]);
    assert!(
        update_title(&server, &format!("song={}", ";".repeat(1025)), SECRET)
            .await?
            .starts_with(b"HTTP/1.1 400")
    );
    drop(encoder);
    drop(reader);
    drop(plain);
    until(|| {
        metric(&server.metrics, "active_sources") == 0
            && metric(&server.metrics, "active_listeners") == 0
    })
    .await?;
    assert!(
        update_title(&server, "song=Inactive", SECRET)
            .await?
            .starts_with(b"HTTP/1.1 404")
    );
    let mut successor = source(&server, "SOURCE", "ICE/1.0").await?;
    let mut next = icy_listener(&server, "1").await?;
    let mut next_plain = listener(&server).await?;
    assert_eq!(
        read_icy_interval(&mut successor, &mut next, &mut next_plain, 7).await?,
        b"StreamTitle='';\0"
    );
    assert_eq!(metric(&server.metrics, "metadata_updates_total"), 9);
    drop(successor);
    drop(next);
    drop(next_plain);
    server.stop().await
}

#[tokio::test]
async fn icy_boundary_inside_single_ingress_allocation() -> TestResult {
    let server = TestServer::start(config()).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut reader = icy_listener(&server, "1").await?;
    let audio: Vec<u8> = (0..48001).map(|i| (i % 251) as u8).collect();
    encoder.write_all(&audio).await?;
    let mut decoded = Vec::new();
    for index in 0..3 {
        let mut part = vec![0; 16000];
        timeout(Duration::from_secs(2), reader.read_exact(&mut part)).await??;
        decoded.extend_from_slice(&part);
        let units = timeout(Duration::from_secs(2), reader.read_u8()).await??;
        assert_eq!(units, if index == 0 { 1 } else { 0 });
        let mut block = vec![0; usize::from(units) * 16];
        timeout(Duration::from_secs(2), reader.read_exact(&mut block)).await??;
    }
    decoded.push(timeout(Duration::from_secs(2), reader.read_u8()).await??);
    assert_eq!(decoded, audio);
    until(|| metric(&server.metrics, "audio_bytes_served_total") == audio.len() as u64).await?;
    assert_eq!(
        metric(&server.metrics, "icy_metadata_bytes_served_total"),
        19
    );
    assert_eq!(
        metric(&server.metrics, "bytes_served_total"),
        audio.len() as u64 + 19
    );
    drop(reader);
    drop(encoder);
    server.stop().await
}

fn ogg_pages(input: &[u8]) -> Vec<&[u8]> {
    let mut pages = Vec::new();
    let mut offset = 0;
    while offset < input.len() {
        let count = usize::from(input[offset + 26]);
        let length = 27
            + count
            + input[offset + 27..offset + 27 + count]
                .iter()
                .map(|v| usize::from(*v))
                .sum::<usize>();
        pages.push(&input[offset..offset + length]);
        offset += length;
    }
    pages
}
async fn media_source(server: &TestServer, mime: &str) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.address).await?;
    socket
        .write_all(
            source_head("PUT", "HTTP/1.1", "")
                .replace("audio/mpeg", mime)
                .as_bytes(),
        )
        .await?;
    assert!(head(&mut socket).await?.starts_with(b"HTTP/1.0 200"));
    Ok(socket)
}
async fn media_listener(server: &TestServer, mime: &str) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.address).await?;
    socket
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\nIcy-Metadata: 1\r\n\r\n")
        .await?;
    let response = String::from_utf8(head(&mut socket).await?)?.to_lowercase();
    assert!(response.starts_with("http/1.0 200"), "{response}");
    assert!(response.contains(&format!("content-type: {mime}")));
    assert!(!response.contains("icy-metaint:"));
    Ok(socket)
}
#[tokio::test]
async fn ogg_late_join_headers_chains_and_corruption_isolation() -> TestResult {
    for (mime, input) in [
        (
            "audio/ogg",
            include_bytes!("../fixtures/audio/opus.ogg").as_slice(),
        ),
        (
            "application/ogg",
            include_bytes!("../fixtures/audio/vorbis.ogg").as_slice(),
        ),
    ] {
        let mut settings = config();
        settings.limits.join_bytes = 64 * 1024;
        settings.limits.ring_bytes = 64 * 1024;
        let server = TestServer::start(settings).await?;
        let mut encoder = media_source(&server, mime).await?;
        let not_ready = request(
            server.address,
            b"HEAD /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await?;
        assert!(not_ready.starts_with(b"HTTP/1.1 404"));
        let pages = ogg_pages(input);
        let header_pages = 2;
        let prefix: Vec<u8> = pages[..header_pages].concat();
        let accepted: Vec<u8> = pages[..pages.len() - 1].concat();
        encoder.write_all(&accepted).await?;
        until(|| metric(&server.metrics, "bytes_ingested_total") == accepted.len() as u64).await?;
        let mut listener = media_listener(&server, mime).await?;
        let mut initialization = vec![0; prefix.len()];
        timeout(
            Duration::from_secs(2),
            listener.read_exact(&mut initialization),
        )
        .await??;
        assert_eq!(initialization, prefix);
        let mut first_page = [0; 27];
        timeout(Duration::from_secs(2), listener.read_exact(&mut first_page)).await??;
        assert_eq!(&first_page[..4], b"OggS");
        assert_eq!(first_page[5] & 3, 0);
        // Every subsequent byte through EOS and the next chain is delivered unchanged.
        // A fresh listener after EOS is refused until new initialization is ready.
        encoder.write_all(pages[pages.len() - 1]).await?;
        until(|| metric(&server.metrics, "bytes_ingested_total") == input.len() as u64).await?;
        assert!(
            request(
                server.address,
                b"HEAD /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            )
            .await?
            .starts_with(b"HTTP/1.1 404")
        );
        encoder.write_all(&prefix).await?;
        until(|| {
            metric(&server.metrics, "bytes_ingested_total") == (input.len() + prefix.len()) as u64
        })
        .await?;
        let mut next = media_listener(&server, mime).await?;
        let mut cache = vec![0; prefix.len()];
        timeout(Duration::from_secs(2), next.read_exact(&mut cache)).await??;
        assert_eq!(cache, prefix);
        drop(next);
        drop(listener);
        drop(encoder);
        server.stop().await?;
    }
    let server = TestServer::start(config()).await?;
    let mut healthy = source(&server, "PUT", "HTTP/1.1").await?;
    let mut sink = listener(&server).await?;
    let mut bad = TcpStream::connect(server.address).await?;
    let head = source_head("PUT", "HTTP/1.1", "")
        .replace("/station.mp3", "/other.mp3")
        .replace(&auth(SECRET), &auth(&format!("{SECRET}-other")))
        .replace("audio/mpeg", "audio/ogg");
    bad.write_all(head.as_bytes()).await?;
    assert!(crate::head(&mut bad).await?.starts_with(b"HTTP/1.0 200"));
    bad.write_all(&[0; 27]).await?;
    until(|| metric(&server.metrics, "active_sources") == 1).await?;
    healthy.write_all(AUDIO).await?;
    let mut received = vec![0; AUDIO.len()];
    timeout(Duration::from_secs(2), sink.read_exact(&mut received)).await??;
    assert_eq!(received, AUDIO);
    drop(bad);
    drop(healthy);
    drop(sink);
    server.stop().await
}
#[tokio::test]
async fn adts_passthrough_and_frame_aligned_late_join() -> TestResult {
    let input = include_bytes!("../fixtures/audio/aac.adts");
    let mut settings = config();
    settings.limits.join_bytes = 4096;
    let server = TestServer::start(settings).await?;
    let mut encoder = media_source(&server, "audio/aacp").await?;
    encoder.write_all(input).await?;
    until(|| metric(&server.metrics, "bytes_ingested_total") == input.len() as u64).await?;
    let mut sink = TcpStream::connect(server.address).await?;
    sink.write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    assert!(String::from_utf8(head(&mut sink).await?)?.contains("audio/aacp"));
    let mut header = [0; 7];
    timeout(Duration::from_secs(2), sink.read_exact(&mut header)).await??;
    let mut offsets = Vec::new();
    let mut position = 0;
    while position < input.len() {
        offsets.push(position);
        let h = &input[position..];
        let length =
            (usize::from(h[3] & 3) << 11) | (usize::from(h[4]) << 3) | usize::from(h[5] >> 5);
        assert!(length >= 7);
        position += length;
    }
    let offset = offsets
        .into_iter()
        .find(|offset| *offset >= input.len() - 4096 && input[*offset..*offset + 7] == header)
        .ok_or("join outside known ADTS frames")?;
    let mut tail = vec![0; input.len() - offset - 7];
    timeout(Duration::from_secs(2), sink.read_exact(&mut tail)).await??;
    assert_eq!(tail, &input[offset + 7..]);
    drop(sink);
    drop(encoder);
    server.stop().await
}

const HLS_SECRET: &str = "disposable-hls-test-secret-0123456789";
fn hls_settings() -> quikcast::hls::HlsConfig {
    quikcast::hls::HlsConfig {
        secret: Some(HLS_SECRET.into()),
        max_segment_bytes: 64 * 1024,
        max_segments: 32,
        rendition_budget: 4 * 1024 * 1024,
        allocation_budget: 16 * 1024 * 1024,
        ..quikcast::hls::HlsConfig::default()
    }
}
#[allow(clippy::too_many_arguments)] // Explicit wire fields keep test requests reviewable.
async fn hls_api(
    server: &TestServer,
    method: &str,
    path: &str,
    stream: Option<u64>,
    rendition: Option<u64>,
    mime: Option<&str>,
    body: &[u8],
    extra: &str,
) -> TestResult<Vec<u8>> {
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Length: {}\r\n",
        STANDARD.encode(format!("hls:{HLS_SECRET}")),
        body.len()
    );
    if let Some(g) = stream {
        head.push_str(&format!("X-HLS-Generation: {g}\r\n"));
    }
    if let Some(g) = rendition {
        head.push_str(&format!("X-HLS-Rendition-Generation: {g}\r\n"));
    }
    if let Some(mime) = mime {
        head.push_str(&format!("Content-Type: {mime}\r\n"));
    }
    head.push_str(extra);
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    finite_request(server.admin, &bytes)
        .await
        .map_err(|error| format!("{method} {path}: {error}").into())
}
fn response_body(raw: &[u8]) -> TestResult<&[u8]> {
    let offset = raw
        .windows(4)
        .position(|v| v == b"\r\n\r\n")
        .ok_or("missing response head")?;
    Ok(&raw[offset + 4..])
}
fn generation(raw: &[u8]) -> TestResult<u64> {
    assert!(
        raw.starts_with(b"HTTP/1.1 201"),
        "{}",
        String::from_utf8_lossy(raw)
    );
    let value: serde_json::Value = serde_json::from_slice(response_body(raw)?)?;
    value["generation"]
        .as_str()
        .ok_or("missing generation")?
        .parse()
        .map_err(Into::into)
}
fn description(revision: u64, start: u64, end: u64, ended: bool) -> Vec<u8> {
    format!(
        "{{\"expected_revision\":{revision},\"end\":{ended},\"segments\":[{}]}}",
        (start..=end)
            .map(|sequence| format!("{{\"sequence\":{sequence},\"duration_ms\":2000}}"))
            .collect::<Vec<_>>()
            .join(",")
    )
    .into_bytes()
}
#[tokio::test]
async fn typed_hls_upload_publication_and_independent_lifecycles() -> TestResult {
    let mut settings = config();
    settings.hls = Some(hls_settings());
    settings.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        token_file: None,
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut audio = listener(&server).await?;
    let path = "/internal/v1/hls/streams/station";
    let stream = generation(&hls_api(&server, "PUT", path, None, None, None, b"", "").await?)?;
    let rendpath = format!("{path}/renditions/aac");
    let rendition = generation(
        &hls_api(
            &server,
            "PUT",
            &rendpath,
            Some(stream),
            None,
            Some("application/json"),
            br#"{"target_duration":3,"window_segments":6,"bandwidth":96000,"codecs":"mp4a.40.2"}"#,
            "",
        )
        .await?,
    )?;
    let segment = include_bytes!("../fixtures/hls/tone-0.ts");
    for sequence in 0..7 {
        let response = hls_api(
            &server,
            "PUT",
            &format!("{rendpath}/segments/{sequence}"),
            Some(stream),
            Some(rendition),
            Some("video/mp2t"),
            segment,
            "X-HLS-Duration-Ms: 2000\r\n",
        )
        .await?;
        assert!(
            response.starts_with(b"HTTP/1.1 201"),
            "{}",
            String::from_utf8_lossy(&response)
        );
    }
    let publish = format!("{rendpath}/publication");
    let wrong = hls_api(
        &server,
        "PUT",
        &publish,
        Some(stream),
        Some(rendition),
        Some("application/json"),
        &description(0, 0, 8, false),
        "",
    )
    .await?;
    assert!(wrong.starts_with(b"HTTP/1.1 400") || wrong.starts_with(b"HTTP/1.1 409"));
    assert!(
        hls_api(
            &server,
            "PUT",
            &publish,
            Some(stream),
            Some(rendition),
            Some("application/json"),
            &description(0, 0, 5, false),
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    assert!(
        hls_api(
            &server,
            "PUT",
            &publish,
            Some(stream),
            Some(rendition),
            Some("application/json"),
            &description(0, 0, 5, false),
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 409")
    );
    assert_eq!(
        management(&server, "GET", "/api/hls").await?.1[0]["name"],
        "station"
    );
    assert_eq!(
        management(&server, "GET", "/api/hls/station").await?.1["rendition_count"],
        1
    );
    assert_eq!(
        management(&server, "GET", "/api/hls/station/renditions")
            .await?
            .1[0]["name"],
        "aac"
    );
    let operational = management(&server, "GET", "/api/hls/station/renditions/aac")
        .await?
        .1;
    assert_eq!(operational["playlist_revision"], 1);
    assert_eq!(operational["retained_bytes"], 7 * segment.len());
    assert_eq!(management(&server, "GET", "/api/hls/missing").await?.0, 404);
    assert_eq!(
        management(&server, "GET", "/api/hls/station/renditions/missing")
            .await?
            .0,
        404
    );
    let index = request(
        server.address,
        b"GET /hls/station/aac/index.m3u8 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(response_body(&index)?.starts_with(b"#EXTM3U\n"));
    assert!(String::from_utf8_lossy(&index).contains("application/vnd.apple.mpegurl"));
    assert!(String::from_utf8_lossy(&index).contains(&format!("{rendition}-0.ts")));
    let object = format!("/hls/station/aac/{rendition}-0.ts");
    let response = request(
        server.address,
        format!("GET {object} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes(),
    )
    .await?;
    assert_eq!(response_body(&response)?, segment);
    let head = request(
        server.address,
        format!("HEAD {object} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes(),
    )
    .await?;
    assert!(response_body(&head)?.is_empty());
    assert!(String::from_utf8_lossy(&head).contains(&format!("content-length: {}", segment.len())));
    assert!(
        request(
            server.address,
            format!("GET {object} HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-10\r\n\r\n")
                .as_bytes()
        )
        .await?
        .starts_with(b"HTTP/1.1 206")
    );
    assert!(request(server.address,format!("GET {object} HTTP/1.1\r\nHost: localhost\r\nIf-None-Match: \"{rendition}-0\"\r\n\r\n").as_bytes()).await?.starts_with(b"HTTP/1.1 304"));
    assert!(
        hls_api(
            &server,
            "PUT",
            &format!("{path}/master"),
            Some(stream),
            None,
            Some("application/json"),
            br#"{"expected_revision":0,"renditions":["aac"]}"#,
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    let master = request(
        server.address,
        b"GET /hls/station/master.m3u8 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(String::from_utf8_lossy(&master).contains("BANDWIDTH=96000,CODECS=\"mp4a.40.2\""));
    let mut partial = TcpStream::connect(server.admin).await?;
    let partial_head = format!(
        "PUT {rendpath}/segments/9 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nX-HLS-Generation: {stream}\r\nX-HLS-Rendition-Generation: {rendition}\r\nX-HLS-Duration-Ms: 2000\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nExpect: 100-continue\r\n\r\n",
        STANDARD.encode(format!("hls:{HLS_SECRET}")),
        segment.len()
    );
    partial.write_all(partial_head.as_bytes()).await?;
    assert!(
        crate::head(&mut partial)
            .await?
            .starts_with(b"HTTP/1.1 100")
    );
    partial.write_all(&segment[..100]).await?;
    until(|| metric(&server.metrics, "hls_active_uploads") == 1).await?;
    let missing = request(
        server.address,
        format!("GET /hls/station/aac/{rendition}-9.ts HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .as_bytes(),
    )
    .await?;
    assert!(missing.starts_with(b"HTTP/1.1 404"));
    encoder.write_all(AUDIO).await?;
    let mut bytes = vec![0; AUDIO.len()];
    timeout(Duration::from_secs(2), audio.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, AUDIO);
    drop(partial);
    until(|| metric(&server.metrics, "hls_active_uploads") == 0).await?;
    assert!(
        hls_api(
            &server,
            "PUT",
            &format!("{rendpath}/segments/0"),
            Some(stream),
            Some(rendition),
            Some("video/mp2t"),
            segment,
            "X-HLS-Duration-Ms: 2000\r\n"
        )
        .await?
        .starts_with(b"HTTP/1.1 409")
    );
    assert!(
        hls_api(
            &server,
            "PUT",
            &format!("{rendpath}/segments/7"),
            Some(stream),
            Some(rendition),
            Some("video/mp2t"),
            b"not transport packets",
            "X-HLS-Duration-Ms: 2000\r\n"
        )
        .await?
        .starts_with(b"HTTP/1.1 400")
    );
    assert!(
        hls_api(
            &server,
            "PUT",
            &publish,
            Some(stream + 1),
            Some(rendition),
            Some("application/json"),
            &description(1, 1, 6, false),
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 409")
    );
    assert!(
        hls_api(
            &server,
            "PUT",
            &publish,
            Some(stream),
            Some(rendition),
            Some("application/json"),
            &description(1, 1, 6, false),
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    drop(encoder);
    drop(audio);
    until(|| metric(&server.metrics, "active_sources") == 0).await?;
    assert!(
        request(
            server.address,
            format!("GET {object} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes()
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    assert!(
        hls_api(
            &server,
            "POST",
            &format!("{rendpath}/end"),
            Some(stream),
            Some(rendition),
            Some("application/json"),
            br#"{"expected_revision":2}"#,
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    assert!(
        hls_api(
            &server,
            "POST",
            &format!("{path}/end"),
            Some(stream),
            None,
            None,
            b"",
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 204")
    );
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut audio = listener(&server).await?;
    assert!(
        hls_api(&server, "DELETE", path, Some(stream), None, None, b"", "")
            .await?
            .starts_with(b"HTTP/1.1 204")
    );
    assert!(
        request(
            server.address,
            b"GET /hls/station/aac/index.m3u8 HTTP/1.1\r\nHost: localhost\r\n\r\n"
        )
        .await?
        .starts_with(b"HTTP/1.1 404")
    );
    encoder.write_all(AUDIO).await?;
    timeout(Duration::from_secs(2), audio.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, AUDIO);
    drop(encoder);
    drop(audio);
    let metrics = server.metrics.clone();
    server.stop().await?;
    assert_eq!(metric(&metrics, "hls_allocation_reserved_bytes"), 0);
    Ok(())
}

async fn finite_request(address: SocketAddr, bytes: &[u8]) -> TestResult<Vec<u8>> {
    let mut socket = TcpStream::connect(address).await?;
    socket.write_all(bytes).await?;
    let mut response = head(&mut socket).await?;
    let headers = String::from_utf8(response.clone())?;
    let length = headers
        .lines()
        .find_map(|line| {
            line.to_lowercase()
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    if length > 256 * 1024 {
        return Err("finite test response exceeds ceiling".into());
    }
    let mut body = vec![0; length];
    timeout(Duration::from_secs(2), socket.read_exact(&mut body)).await??;
    response.extend_from_slice(&body);
    Ok(response)
}

#[tokio::test]
async fn hls_only_authentication_bounds_chunking_and_owned_shutdown() -> TestResult {
    let mut settings = config();
    settings.mounts.clear();
    settings.hls = Some(hls_settings());
    let server = TestServer::start(settings).await?;
    let path = "/internal/v1/hls/streams/only";
    let denied=finite_request(server.admin,format!("PUT {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Length: 0\r\n\r\n",auth(SECRET)).as_bytes()).await?;
    assert!(denied.starts_with(b"HTTP/1.1 401"));
    assert!(String::from_utf8_lossy(&denied).contains("Quikcast HLS"));
    assert!(
        finite_request(
            server.address,
            format!("PUT {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
                .as_bytes()
        )
        .await?
        .starts_with(b"HTTP/1.1 404")
    );
    let stream = generation(&hls_api(&server, "PUT", path, None, None, None, b"", "").await?)?;
    let rendition_path = format!("{path}/renditions/audio");
    let rendition=generation(&hls_api(&server,"PUT",&rendition_path,Some(stream),None,Some("application/json"),br#"{"target_duration":2,"window_segments":6,"bandwidth":96000,"codecs":"mp4a\u002e40.2"}"#,"").await?)?;
    let segment = include_bytes!("../fixtures/hls/tone-0.ts");
    let authorization = STANDARD.encode(format!("hls:{HLS_SECRET}"));
    let mut chunked=format!("PUT {rendition_path}/segments/0 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {authorization}\r\nX-HLS-Generation: {stream}\r\nX-HLS-Rendition-Generation: {rendition}\r\nX-HLS-Duration-Ms: 2005\r\nContent-Type: video/mp2t\r\nTransfer-Encoding: chunked\r\n\r\n").into_bytes();
    for chunk in segment.chunks(317) {
        chunked.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        chunked.extend_from_slice(chunk);
        chunked.extend_from_slice(b"\r\n");
    }
    chunked.extend_from_slice(b"0\r\n\r\n");
    assert!(
        finite_request(server.admin, &chunked)
            .await?
            .starts_with(b"HTTP/1.1 201")
    );
    let oversized_body = segment.repeat(3);
    let mut oversized_chunked=format!("PUT {rendition_path}/segments/5 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {authorization}\r\nX-HLS-Generation: {stream}\r\nX-HLS-Rendition-Generation: {rendition}\r\nX-HLS-Duration-Ms: 2000\r\nContent-Type: video/mp2t\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",oversized_body.len()).into_bytes();
    oversized_chunked.extend_from_slice(&oversized_body);
    oversized_chunked.extend_from_slice(b"\r\n0\r\n\r\n");
    assert!(
        finite_request(server.admin, &oversized_chunked)
            .await?
            .starts_with(b"HTTP/1.1 413")
    );
    let inspect = hls_api(&server, "GET", &rendition_path, None, None, None, b"", "").await?;
    let state: serde_json::Value = serde_json::from_slice(response_body(&inspect)?)?;
    assert_eq!(
        state["generation"].as_str(),
        Some(rendition.to_string().as_str())
    );
    assert_eq!(state["revision"].as_u64(), Some(0));
    let mut pending = Vec::new();
    for sequence in 1..=4 {
        let mut socket = TcpStream::connect(server.admin).await?;
        let head = format!(
            "PUT {rendition_path}/segments/{sequence} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {authorization}\r\nX-HLS-Generation: {stream}\r\nX-HLS-Rendition-Generation: {rendition}\r\nX-HLS-Duration-Ms: 2000\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nExpect: 100-continue\r\n\r\n",
            segment.len()
        );
        socket.write_all(head.as_bytes()).await?;
        assert!(crate::head(&mut socket).await?.starts_with(b"HTTP/1.1 100"));
        pending.push(socket);
    }
    until(|| metric(&server.metrics, "hls_active_uploads") == 4).await?;
    let mut excess = TcpStream::connect(server.admin).await?;
    let head = format!(
        "PUT {rendition_path}/segments/5 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {authorization}\r\nX-HLS-Generation: {stream}\r\nX-HLS-Rendition-Generation: {rendition}\r\nX-HLS-Duration-Ms: 2000\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nExpect: 100-continue\r\n\r\n",
        segment.len()
    );
    excess.write_all(head.as_bytes()).await?;
    assert!(crate::head(&mut excess).await?.starts_with(b"HTTP/1.1 503"));
    drop(excess);
    drop(pending);
    until(|| metric(&server.metrics, "hls_active_uploads") == 0).await?;
    let oversized = format!(
        "PUT {rendition_path}/segments/5 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {authorization}\r\nX-HLS-Generation: {stream}\r\nX-HLS-Rendition-Generation: {rendition}\r\nX-HLS-Duration-Ms: 2000\r\nContent-Type: video/mp2t\r\nContent-Length: 65537\r\nExpect: 100-continue\r\n\r\n"
    );
    let mut socket = TcpStream::connect(server.admin).await?;
    socket.write_all(oversized.as_bytes()).await?;
    assert!(crate::head(&mut socket).await?.starts_with(b"HTTP/1.1 413"));
    drop(socket);
    assert!(
        hls_api(
            &server,
            "PUT",
            &format!("{rendition_path}/arbitrary.m3u8"),
            Some(stream),
            Some(rendition),
            None,
            b"",
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 404")
    );
    let mut interrupted = TcpStream::connect(server.admin).await?;
    interrupted.write_all(head.as_bytes()).await?;
    assert!(
        crate::head(&mut interrupted)
            .await?
            .starts_with(b"HTTP/1.1 100")
    );
    until(|| metric(&server.metrics, "hls_active_uploads") == 1).await?;
    let metrics = server.metrics.clone();
    server.stop().await?;
    drop(interrupted);
    assert_eq!(metric(&metrics, "hls_active_uploads"), 0);
    assert_eq!(metric(&metrics, "hls_allocation_reserved_bytes"), 0);
    Ok(())
}

#[test]
fn hls_credentials_cannot_reuse_a_source_secret() -> TestResult {
    let mut settings = config();
    let mut hls = hls_settings();
    hls.secret = Some(SECRET.into());
    settings.hls = Some(hls);
    assert!(matches!(
        Server::new(settings),
        Err(quikcast::error::Error::Configuration(_))
    ));
    Ok(())
}

const MANAGEMENT_TOKEN: &str = "test-management-token-abcdef0123456789";
async fn management(
    server: &TestServer,
    method: &str,
    path: &str,
) -> TestResult<(u16, serde_json::Value)> {
    let response=request(server.admin,format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {MANAGEMENT_TOKEN}\r\n\r\n").as_bytes()).await?;
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("response framing")?;
    let head = std::str::from_utf8(&response[..split])?;
    let code = head.split_whitespace().nth(1).ok_or("status")?.parse()?;
    let body = &response[split + 4..];
    Ok((
        code,
        if body.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(body)?
        },
    ))
}
#[tokio::test]
async fn native_management_controls_real_source_and_listener_transports() -> TestResult {
    let mut settings = config();
    settings.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        token_file: None,
        ..Default::default()
    });
    settings.mounts[0].listener_limit = Some(1);
    settings.trusted_proxies.ips = vec!["127.0.0.1/32".into()];
    let server = TestServer::start(settings).await?;
    let response = request(
        server.admin,
        b"GET /api/server HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(response.starts_with(b"HTTP/1.1 401"));
    assert_eq!(
        management(&server, "GET", "/api/server").await?.1["name"],
        "Quikcast"
    );
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut client = TcpStream::connect(server.address).await?;
    client.write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\nUser-Agent: Management Test\r\nX-Forwarded-For: 203.0.113.10\r\nIcy-Metadata: 1\r\n\r\n").await?;
    let headers = String::from_utf8(head(&mut client).await?)?;
    assert!(headers.to_lowercase().contains("server: quikcast"));
    assert!(headers.to_lowercase().contains("icy-metaint: 16000"));
    let rejection = request(
        server.address,
        b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(rejection.starts_with(b"HTTP/1.1 503"));
    assert_eq!(metric(&server.metrics, "admission_rejections_total"), 2); // unauthorized API + local limit
    encoder.write_all(&AUDIO[..4096]).await?;
    let mut audio = vec![0; 4096];
    client.read_exact(&mut audio).await?;
    assert_eq!(audio, &AUDIO[..4096]);
    let (_, page) = management(
        &server,
        "GET",
        "/api/listeners?mount=%2Fstation.mp3&limit=1",
    )
    .await?;
    let record = &page["items"][0];
    let id = record["id"].as_str().ok_or("id")?;
    assert_eq!(record["connection"]["client_ip"], "203.0.113.10");
    assert_eq!(record["connection"]["user_agent"], "Management Test");
    assert_eq!(record["icy_metadata"], true);
    assert_eq!(record["bytes_sent"], 4096);
    let mount = management(&server, "GET", "/api/mounts/station.mp3")
        .await?
        .1;
    assert_eq!(mount["bytes_served"], 4096);
    assert_eq!(
        mount["source"]["source_metadata"]["declared_sample_rate_hz"],
        44100
    );
    assert_eq!(
        management(&server, "DELETE", &format!("/api/listeners/{id}"))
            .await?
            .0,
        204
    );
    let mut end = Vec::new();
    timeout(Duration::from_secs(2), client.read_to_end(&mut end)).await??;
    assert_eq!(
        management(&server, "GET", &format!("/api/listeners/{id}"))
            .await?
            .0,
        404
    );
    assert_eq!(metric(&server.metrics, "active_listeners"), 0);
    let mut next = listener(&server).await?;
    let source_info = management(&server, "GET", "/api/sources/station.mp3")
        .await?
        .1;
    let generation = source_info["generation"].as_u64().ok_or("generation")?;
    assert_eq!(
        management(
            &server,
            "DELETE",
            &format!("/api/sources/station.mp3?generation={generation}")
        )
        .await?
        .0,
        204
    );
    let mut end = Vec::new();
    timeout(Duration::from_secs(2), next.read_to_end(&mut end)).await??;
    let mut source_end = Vec::new();
    timeout(Duration::from_secs(2), encoder.read_to_end(&mut source_end)).await??;
    until(|| metric(&server.metrics, "active_sources") == 0).await?;
    let _reconnected = source(&server, "SOURCE", "ICE/1.0").await?;
    assert_eq!(
        management(
            &server,
            "DELETE",
            &format!("/api/sources/station.mp3?generation={generation}")
        )
        .await?
        .0,
        409
    );
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    assert_eq!(
        management(&server, "GET", "/api/stats").await?.1["active_listeners"],
        0
    );
    server.stop().await
}

#[tokio::test]
async fn administrative_disconnect_cancels_framed_source_body() -> TestResult {
    let mut settings = config();
    settings.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        token_file: None,
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let mut encoder = TcpStream::connect(server.address).await?;
    encoder
        .write_all(
            source_head(
                "PUT",
                "HTTP/1.1",
                "Transfer-Encoding: chunked\r\nExpect: 100-continue\r\n",
            )
            .as_bytes(),
        )
        .await?;
    assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.1 100"));
    // Inspection is the explicit admission observation; no timing sleep determines the race.
    timeout(Duration::from_secs(2), async {
        loop {
            if !management(&server, "GET", "/api/sources/station.mp3")
                .await?
                .1
                .is_null()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    assert_eq!(
        management(&server, "DELETE", "/api/sources/station.mp3")
            .await?
            .0,
        204
    );
    let mut response = Vec::new();
    timeout(Duration::from_secs(2), encoder.read_to_end(&mut response)).await??;
    assert!(response.starts_with(b"HTTP/1.1 200"));
    assert!(
        server
            .metrics
            .render(true)
            .contains("source_disconnects_total{reason=\"administrative_disconnect\"} 1")
    );
    assert_eq!(
        management(&server, "GET", "/api/sources/station.mp3")
            .await?
            .1,
        serde_json::Value::Null
    );
    server.stop().await
}

fn drain_settings() -> Config {
    let mut settings = config();
    settings.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        token_file: None,
        ..Default::default()
    });
    settings
}
async fn observe_metric(metrics: &Metrics, name: &str, expected: u64) -> TestResult {
    timeout(Duration::from_secs(2), async {
        while metric(metrics, name) != expected {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn drain_preserves_streams_inspection_health_and_administrative_controls() -> TestResult {
    let server = TestServer::start(drain_settings()).await?;
    assert!(
        request(
            server.admin,
            b"GET /health/ready HTTP/1.1\r\nHost: localhost\r\n\r\n"
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut first = listener(&server).await?;
    let mut second = listener(&server).await?;
    // TCP connections/request lines existed before drain; neither has completed admission.
    let mut pending_listener = TcpStream::connect(server.address).await?;
    pending_listener
        .write_all(b"GET /station.mp3 HTTP/1.1\r\n")
        .await?;
    let mut pending_source = TcpStream::connect(server.address).await?;
    pending_source
        .write_all(b"SOURCE /other.mp3 HTTP/1.0\r\n")
        .await?;
    let initial = management(&server, "GET", "/api/server").await?.1;
    assert_eq!(initial["state"], "accepting");
    assert!(initial["drain_started_at"].is_null());
    let (status, drained) = management(&server, "POST", "/api/server/drain").await?;
    assert_eq!(status, 200);
    assert_eq!(drained["state"], "draining");
    let duplicate = management(&server, "POST", "/api/server/drain").await?.1;
    assert_eq!(drained["drain_started_at"], duplicate["drain_started_at"]);
    pending_listener
        .write_all(b"Host: localhost\r\n\r\n")
        .await?;
    assert!(
        head(&mut pending_listener)
            .await?
            .starts_with(b"HTTP/1.1 503")
    );
    pending_source
        .write_all(
            format!(
                "Authorization: Basic {}\r\nContent-Type: audio/mpeg\r\n\r\n",
                auth(&format!("{SECRET}-other"))
            )
            .as_bytes(),
        )
        .await?;
    assert!(
        head(&mut pending_source)
            .await?
            .starts_with(b"HTTP/1.0 503")
    );
    let rejection = request(
        server.address,
        b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(rejection.starts_with(b"HTTP/1.1 503"));
    assert_eq!(response_body(&rejection)?, b"Server draining\n");
    let rejected_framed = source_head("PUT", "HTTP/1.1", "Content-Length: 0\r\n");
    assert!(
        request(server.address, rejected_framed.as_bytes())
            .await?
            .starts_with(b"HTTP/1.1 503")
    );
    let before_health = metric(&server.metrics, "drain_rejections_total");
    assert_eq!(before_health, 4);
    let readiness = request(
        server.admin,
        b"GET /health/ready HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(readiness.starts_with(b"HTTP/1.1 503"));
    assert_eq!(response_body(&readiness)?, b"Server draining\n");
    assert!(
        request(
            server.admin,
            b"GET /health/live HTTP/1.1\r\nHost: localhost\r\n\r\n"
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    let metrics = request(
        server.admin,
        b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(String::from_utf8_lossy(response_body(&metrics)?).contains("ready 0\n"));
    assert_eq!(
        metric(&server.metrics, "drain_rejections_total"),
        before_health
    );
    for path in [
        "/api/server",
        "/api/stats",
        "/api/mounts",
        "/api/mounts/station.mp3",
        "/api/sources/station.mp3",
        "/api/listeners?mount=%2Fstation.mp3",
    ] {
        assert_eq!(management(&server, "GET", path).await?.0, 200);
    }
    assert_eq!(
        management(&server, "GET", "/api/stats").await?.1["drain_rejections"],
        4
    );
    assert_eq!(
        management(&server, "GET", "/api/mounts/station.mp3")
            .await?
            .1["state"],
        "draining"
    );
    encoder.write_all(&AUDIO[..4096]).await?;
    for client in [&mut first, &mut second] {
        let mut bytes = vec![0; 4096];
        timeout(Duration::from_secs(2), client.read_exact(&mut bytes)).await??;
        assert_eq!(bytes, &AUDIO[..4096]);
    }
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    assert_eq!(metric(&server.metrics, "active_listeners"), 2);
    let page = management(&server, "GET", "/api/listeners?mount=%2Fstation.mp3")
        .await?
        .1;
    let id = page["items"][0]["id"].as_str().ok_or("listener ID")?;
    assert_eq!(
        management(&server, "GET", &format!("/api/listeners/{id}"))
            .await?
            .0,
        200
    );
    assert_eq!(
        management(&server, "DELETE", &format!("/api/listeners/{id}"))
            .await?
            .0,
        204
    );
    observe_metric(&server.metrics, "active_listeners", 1).await?;
    assert_eq!(
        management(&server, "DELETE", "/api/sources/station.mp3")
            .await?
            .0,
        204
    );
    for client in [&mut first, &mut second, &mut encoder] {
        let mut remaining = Vec::new();
        timeout(Duration::from_secs(2), client.read_to_end(&mut remaining)).await??;
    }
    observe_metric(&server.metrics, "active_sources", 0).await?;
    observe_metric(&server.metrics, "active_listeners", 0).await?;
    server.stop().await
}

#[tokio::test]
async fn graceful_shutdown_while_draining_cleans_active_leases() -> TestResult {
    let server = TestServer::start(drain_settings()).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut client = listener(&server).await?;
    assert_eq!(
        management(&server, "POST", "/api/server/drain").await?.0,
        200
    );
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    assert_eq!(metric(&server.metrics, "active_listeners"), 1);
    let metrics = server.metrics.clone();
    server.stop().await?;
    let mut end = Vec::new();
    client.read_to_end(&mut end).await?;
    encoder.read_to_end(&mut end).await?;
    assert!(
        metrics
            .render(false)
            .contains("source_disconnects_total{reason=\"shutdown\"} 1")
    );
    assert!(
        metrics
            .render(false)
            .contains("listeners_disconnected_total{reason=\"shutdown\"} 1")
    );
    Ok(())
}

#[tokio::test]
async fn drain_hls_option_a_rejects_new_mutations_but_finishes_admitted_upload() -> TestResult {
    let mut settings = drain_settings();
    settings.hls = Some(hls_settings());
    let server = TestServer::start(settings).await?;
    let path = "/internal/v1/hls/streams/drain";
    let stream = generation(&hls_api(&server, "PUT", path, None, None, None, b"", "").await?)?;
    let rendpath = format!("{path}/renditions/aac");
    let rendition = generation(
        &hls_api(
            &server,
            "PUT",
            &rendpath,
            Some(stream),
            None,
            Some("application/json"),
            br#"{"target_duration":3,"window_segments":6,"bandwidth":96000,"codecs":"mp4a.40.2"}"#,
            "",
        )
        .await?,
    )?;
    let segment = include_bytes!("../fixtures/hls/tone-0.ts");
    assert!(
        hls_api(
            &server,
            "PUT",
            &format!("{rendpath}/segments/0"),
            Some(stream),
            Some(rendition),
            Some("video/mp2t"),
            segment,
            "X-HLS-Duration-Ms: 2000\r\n"
        )
        .await?
        .starts_with(b"HTTP/1.1 201")
    );
    assert!(
        hls_api(
            &server,
            "PUT",
            &format!("{rendpath}/publication"),
            Some(stream),
            Some(rendition),
            Some("application/json"),
            &description(0, 0, 0, false),
            ""
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    let mut upload = TcpStream::connect(server.admin).await?;
    let upload_head = format!(
        "PUT {rendpath}/segments/1 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nX-HLS-Generation: {stream}\r\nX-HLS-Rendition-Generation: {rendition}\r\nX-HLS-Duration-Ms: 2000\r\n\r\n",
        STANDARD.encode(format!("hls:{HLS_SECRET}")),
        segment.len()
    );
    upload.write_all(upload_head.as_bytes()).await?;
    upload.write_all(&segment[..188]).await?;
    observe_metric(&server.metrics, "hls_active_uploads", 1).await?;
    assert_eq!(
        management(&server, "POST", "/api/server/drain").await?.0,
        200
    );
    upload.write_all(&segment[188..]).await?;
    assert!(head(&mut upload).await?.starts_with(b"HTTP/1.1 201"));
    observe_metric(&server.metrics, "hls_active_uploads", 0).await?;
    let requests = [
        ("PUT", "/internal/v1/hls/streams/new".to_owned(), None, None),
        ("PUT", format!("{path}/renditions/new"), Some(stream), None),
        (
            "PUT",
            format!("{rendpath}/segments/2"),
            Some(stream),
            Some(rendition),
        ),
        (
            "PUT",
            format!("{rendpath}/publication"),
            Some(stream),
            Some(rendition),
        ),
        ("PUT", format!("{path}/master"), Some(stream), None),
        (
            "POST",
            format!("{rendpath}/end"),
            Some(stream),
            Some(rendition),
        ),
        ("DELETE", rendpath.clone(), Some(stream), Some(rendition)),
        ("POST", format!("{path}/end"), Some(stream), None),
        ("DELETE", path.to_owned(), Some(stream), None),
    ];
    for (method, path, sg, rg) in requests {
        let response = hls_api(&server, method, &path, sg, rg, None, b"", "").await?;
        assert!(
            response.starts_with(b"HTTP/1.1 503"),
            "{}",
            String::from_utf8_lossy(&response)
        );
        assert_eq!(response_body(&response)?, b"Server draining\n");
    }
    assert_eq!(metric(&server.metrics, "drain_rejections_total"), 9);
    assert!(
        hls_api(&server, "GET", path, None, None, None, b"", "")
            .await?
            .starts_with(b"HTTP/1.1 200")
    );
    for api in [
        "/api/hls",
        "/api/hls/drain",
        "/api/hls/drain/renditions",
        "/api/hls/drain/renditions/aac",
    ] {
        assert_eq!(management(&server, "GET", api).await?.0, 200);
    }
    let current = management(&server, "GET", "/api/hls/drain/renditions/aac")
        .await?
        .1;
    assert_eq!(current["state"], "active");
    assert_eq!(current["retained_segment_count"], 2);
    assert_eq!(current["playlist_revision"], 1);
    let playlist = request(
        server.address,
        b"GET /hls/drain/aac/index.m3u8 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(playlist.starts_with(b"HTTP/1.1 200"));
    assert!(response_body(&playlist)?.starts_with(b"#EXTM3U"));
    for sequence in 0..2 {
        let response = request(
            server.address,
            format!(
                "GET /hls/drain/aac/{rendition}-{sequence}.ts HTTP/1.1\r\nHost: localhost\r\n\r\n"
            )
            .as_bytes(),
        )
        .await?;
        assert_eq!(response_body(&response)?, segment);
    }
    server.stop().await
}

const FLAC: &[u8] = include_bytes!("../fixtures/flac/ffmpeg-native.flac");
fn flac_positions() -> TestResult<Vec<usize>> {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/flac/packets.json"))?;
    manifest["packets"]
        .as_array()
        .ok_or("packets missing")?
        .iter()
        .map(|p| Ok(p["pos"].as_str().ok_or("position missing")?.parse()?))
        .collect()
}
#[tokio::test]
async fn flac_initial_late_fanout_reconnect_management_and_isolation() -> TestResult {
    let positions = flac_positions()?;
    let init = &FLAC[..positions[0]];
    let mut settings = config();
    settings.limits.join_bytes = 4096;
    settings.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        token_file: None,
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    for generation in 1..=2 {
        let before = metric(&server.metrics, "bytes_ingested_total");
        let mut encoder = media_source(&server, "audio/flac").await?;
        assert!(
            request(
                server.address,
                b"HEAD /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            )
            .await?
            .starts_with(b"HTTP/1.1 404")
        );
        // Preserve changed generation-local metadata exactly.
        let mut headers = init.to_vec();
        let vendor = headers
            .windows(4)
            .position(|b| b == b"Lavf")
            .ok_or("vendor missing")?;
        headers[vendor] = b'L' + generation as u8;
        encoder.write_all(&headers).await?;
        until(|| metric(&server.metrics, "bytes_ingested_total") >= before + init.len() as u64)
            .await?;
        let mut a = media_listener(&server, "audio/flac").await?;
        let mut b = media_listener(&server, "audio/flac").await?;
        let mut received = vec![0; init.len()];
        a.read_exact(&mut received).await?;
        assert_eq!(received, headers);
        b.read_exact(&mut received).await?;
        assert_eq!(received, headers);
        assert!(
            update_title(&server, "song=Native+FLAC+track", SECRET)
                .await?
                .starts_with(b"HTTP/1.1 200")
        );
        encoder.write_all(&FLAC[positions[0]..positions[5]]).await?;
        let published = &FLAC[positions[0]..positions[4]];
        let mut bytes = vec![0; published.len()];
        timeout(Duration::from_secs(2), a.read_exact(&mut bytes)).await??;
        assert_eq!(bytes, published);
        timeout(Duration::from_secs(2), b.read_exact(&mut bytes)).await??;
        assert_eq!(bytes, published);
        let mut late = media_listener(&server, "audio/flac").await?;
        late.read_exact(&mut received).await?;
        assert_eq!(received, headers);
        let mut start = [0; 6];
        late.read_exact(&mut start).await?;
        assert!(positions[..4].iter().any(|p| FLAC[*p..*p + 6] == start));
        let info = management(&server, "GET", "/api/sources/station.mp3")
            .await?
            .1;
        assert_eq!(info["format"], "flac");
        assert_eq!(info["codec"], "flac");
        assert_eq!(info["content_type"], "audio/flac");
        assert_eq!(info["sample_rate_hz"], 48000);
        assert_eq!(info["channels"], 2);
        assert_eq!(info["bits_per_sample"], 16);
        assert_eq!(info["track"]["title"], "Native FLAC track");
        encoder.write_all(&FLAC[positions[5]..]).await?;
        let rest = &FLAC[positions[4]..positions[positions.len() - 1]];
        let mut bytes = vec![0; rest.len()];
        timeout(Duration::from_secs(2), a.read_exact(&mut bytes)).await??;
        assert_eq!(bytes, rest);
        timeout(Duration::from_secs(2), b.read_exact(&mut bytes)).await??;
        assert_eq!(bytes, rest);
        drop(encoder);
        drop(a);
        drop(b);
        drop(late);
        until(|| metric(&server.metrics, "active_sources") == 0).await?;
    }
    let mut healthy = source(&server, "PUT", "HTTP/1.1").await?;
    let mut sink = listener(&server).await?;
    let mut bad = TcpStream::connect(server.address).await?;
    let request = source_head("SOURCE", "HTTP/1.0", "")
        .replace("audio/mpeg", "audio/flac")
        .replace("/station.mp3", "/other.mp3")
        .replace(&auth(SECRET), &auth(&format!("{SECRET}-other")));
    bad.write_all(request.as_bytes()).await?;
    head(&mut bad).await?;
    bad.write_all(b"not FLAC").await?;
    let mut end = Vec::new();
    timeout(Duration::from_secs(2), bad.read_to_end(&mut end)).await??;
    healthy.write_all(AUDIO).await?;
    let mut bytes = vec![0; AUDIO.len()];
    timeout(Duration::from_secs(2), sink.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, AUDIO);
    drop(healthy);
    drop(sink);
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn flac_chunked_source_preserves_frames() -> TestResult {
    let positions = flac_positions()?;
    let server = TestServer::start(config()).await?;
    let mut encoder = TcpStream::connect(server.address).await?;
    encoder
        .write_all(
            source_head(
                "PUT",
                "HTTP/1.1",
                "Transfer-Encoding: chunked\r\nExpect: 100-continue\r\n",
            )
            .replace("audio/mpeg", "audio/flac")
            .as_bytes(),
        )
        .await?;
    assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.1 100"));
    let init = &FLAC[..positions[0]];
    encoder
        .write_all(format!("{:x}\r\n", init.len()).as_bytes())
        .await?;
    encoder.write_all(init).await?;
    encoder.write_all(b"\r\n").await?;
    until(|| metric(&server.metrics, "bytes_ingested_total") == init.len() as u64).await?;
    let mut sink = media_listener(&server, "audio/flac").await?;
    let mut cache = vec![0; init.len()];
    sink.read_exact(&mut cache).await?;
    assert_eq!(cache, init);
    for part in FLAC[positions[0]..].chunks(7) {
        encoder
            .write_all(format!("{:x}\r\n", part.len()).as_bytes())
            .await?;
        encoder.write_all(part).await?;
        encoder.write_all(b"\r\n").await?;
    }
    let expected = &FLAC[positions[0]..positions[positions.len() - 1]];
    let mut bytes = vec![0; expected.len()];
    timeout(Duration::from_secs(2), sink.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, expected);
    encoder.write_all(b"0\r\n\r\n").await?;
    until(|| metric(&server.metrics, "active_sources") == 0).await?;
    drop(encoder);
    drop(sink);
    server.stop().await?;
    Ok(())
}

// A real FLAC verbatim-subframe fixture assembled without an encoder dependency.
fn flac_verbatim_frame(number: u16) -> Vec<u8> {
    let mut frame = vec![255, 248, 0xca, 0x18]; // fixed 4096 samples, 48 kHz stereo, 16-bit
    if number < 128 {
        frame.push(number as u8);
    } else {
        frame.extend([0xc0 | (number >> 6) as u8, 0x80 | (number & 63) as u8]);
    }
    let mut crc8 = 0_u8;
    for byte in &frame {
        crc8 ^= byte;
        for _ in 0..8 {
            crc8 = (crc8 << 1) ^ if crc8 & 128 != 0 { 7 } else { 0 };
        }
    }
    frame.push(crc8);
    for _ in 0..2 {
        frame.push(2);
        frame.extend([0; 8192]);
    }
    let mut crc16 = 0_u16;
    for byte in &frame {
        crc16 ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc16 = (crc16 << 1) ^ if crc16 & 0x8000 != 0 { 0x8005 } else { 0 };
        }
    }
    frame.extend(crc16.to_be_bytes());
    frame
}
#[tokio::test]
async fn flac_stalled_socket_is_evicted_while_healthy_listener_is_exact() -> TestResult {
    let positions = flac_positions()?;
    let mut init = FLAC[..positions[0]].to_vec();
    init[8..12].copy_from_slice(&[0x10, 0, 0x10, 0]); // STREAMINFO fixed block size
    let mut options = config();
    options.limits.ring_bytes = 512 * 1024;
    options.limits.ring_entries = 128;
    let server = TestServer::start(options).await?;
    let mut encoder = media_source(&server, "audio/flac").await?;
    encoder.write_all(&init).await?;
    until(|| metric(&server.metrics, "bytes_ingested_total") == init.len() as u64).await?;
    let socket = TcpSocket::new_v4()?;
    socket.set_recv_buffer_size(1024)?;
    let mut stopped = socket.connect(server.address).await?;
    stopped
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\nIcy-Metadata: 1\r\n\r\n")
        .await?;
    assert!(
        !String::from_utf8_lossy(&head(&mut stopped).await?)
            .to_lowercase()
            .contains("icy-metaint")
    );
    let mut healthy = media_listener(&server, "audio/flac").await?;
    let mut cache = vec![0; init.len()];
    healthy.read_exact(&mut cache).await?;
    assert_eq!(cache, init);
    let frames: Vec<_> = (0..512).map(flac_verbatim_frame).collect();
    let expected = frames[..frames.len() - 1].concat();
    let reader = tokio::spawn(async move {
        let mut bytes = vec![0; expected.len()];
        timeout(Duration::from_secs(10), healthy.read_exact(&mut bytes)).await??;
        assert_eq!(bytes, expected);
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(healthy)
    });
    for frame in &frames {
        encoder.write_all(frame).await?;
        sleep(Duration::from_millis(1)).await;
    }
    let healthy = timeout(Duration::from_secs(10), reader).await???;
    until(|| metric(&server.metrics, "slow_consumers_total") >= 1).await?;
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    assert!(metric(&server.metrics, "retained_audio_allocation_bytes") <= 512 * 1024 + 32768);
    drop(healthy);
    drop(stopped);
    drop(encoder);
    server.stop().await?;
    Ok(())
}

const OGG_FLAC: &[u8] = include_bytes!("../fixtures/ogg-flac/ffmpeg.ogg");
const OGG_FLAC_MONO: &[u8] = include_bytes!("../fixtures/ogg-flac/ffmpeg-mono.ogg");
#[tokio::test]
async fn ogg_flac_fanout_late_join_chains_reconnect_and_management() -> TestResult {
    for mime in ["audio/ogg", "application/ogg"] {
        let mut settings = config();
        settings.limits.ring_bytes = 64 * 1024;
        settings.limits.join_bytes = 20000;
        settings.management = Some(quikcast::config::ManagementConfig {
            token: Some(MANAGEMENT_TOKEN.into()),
            token_file: None,
            ..Default::default()
        });
        let server = TestServer::start(settings).await?;
        for _ in 0..2 {
            // source reconnect resets initialization
            let mut encoder = media_source(&server, mime).await?;
            let mut expected_total = metric(&server.metrics, "bytes_ingested_total");
            encoder.write_all(&OGG_FLAC[..79]).await?;
            expected_total += 79;
            until(|| metric(&server.metrics, "bytes_ingested_total") == expected_total).await?;
            assert!(
                request(
                    server.address,
                    b"HEAD /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n"
                )
                .await?
                .starts_with(b"HTTP/1.1 404")
            );
            encoder.write_all(&OGG_FLAC[79..162]).await?;
            expected_total += 83;
            until(|| metric(&server.metrics, "bytes_ingested_total") == expected_total).await?;
            let mut first = media_listener(&server, mime).await?;
            let mut second = media_listener(&server, mime).await?;
            let mut init = vec![0; 162];
            first.read_exact(&mut init).await?;
            assert_eq!(init, &OGG_FLAC[..162]);
            second.read_exact(&mut init).await?;
            assert_eq!(init, &OGG_FLAC[..162]);
            assert!(
                update_title(&server, "song=Ogg+FLAC+track", SECRET)
                    .await?
                    .starts_with(b"HTTP/1.1 200")
            );
            let pages = ogg_pages(OGG_FLAC);
            let before_eos = OGG_FLAC.len() - pages.last().ok_or("EOS missing")?.len();
            encoder.write_all(&OGG_FLAC[162..before_eos]).await?;
            expected_total += (before_eos - 162) as u64;
            until(|| metric(&server.metrics, "bytes_ingested_total") == expected_total).await?;
            let mut audio = vec![0; before_eos - 162];
            timeout(Duration::from_secs(2), first.read_exact(&mut audio)).await??;
            assert_eq!(audio, &OGG_FLAC[162..before_eos]);
            timeout(Duration::from_secs(2), second.read_exact(&mut audio)).await??;
            assert_eq!(audio, &OGG_FLAC[162..before_eos]);
            let mut late = media_listener(&server, mime).await?;
            late.read_exact(&mut init).await?;
            assert_eq!(init, &OGG_FLAC[..162]);
            let last_audio = pages[pages.len() - 2];
            let mut joined = vec![0; last_audio.len()];
            timeout(Duration::from_secs(2), late.read_exact(&mut joined)).await??;
            assert_eq!(joined, last_audio);
            let source_info = management(&server, "GET", "/api/sources/station.mp3")
                .await?
                .1;
            assert_eq!(source_info["format"], "ogg-audio");
            assert_eq!(source_info["codec"], "flac");
            assert_eq!(source_info["content_type"], mime);
            assert_eq!(source_info["sample_rate_hz"], 48000);
            assert_eq!(source_info["channels"], 2);
            assert_eq!(source_info["bits_per_sample"], 16);
            assert_eq!(source_info["track"]["title"], "Ogg FLAC track");
            encoder.write_all(&OGG_FLAC[before_eos..]).await?;
            let mut eos = vec![0; OGG_FLAC.len() - before_eos];
            for listener in [&mut first, &mut second, &mut late] {
                timeout(Duration::from_secs(2), listener.read_exact(&mut eos)).await??;
                assert_eq!(eos, &OGG_FLAC[before_eos..]);
            }
            expected_total += eos.len() as u64;
            assert!(
                request(
                    server.address,
                    b"HEAD /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n"
                )
                .await?
                .starts_with(b"HTTP/1.1 404")
            );
            encoder.write_all(&OGG_FLAC_MONO[..79]).await?;
            expected_total += 79;
            until(|| metric(&server.metrics, "bytes_ingested_total") == expected_total).await?;
            let info = management(&server, "GET", "/api/sources/station.mp3")
                .await?
                .1;
            assert_eq!(info["sample_rate_hz"], 44100);
            assert_eq!(info["channels"], 1);
            assert_eq!(info["bits_per_sample"], 24);
            encoder.write_all(&OGG_FLAC_MONO[79..162]).await?;
            expected_total += 83;
            until(|| metric(&server.metrics, "bytes_ingested_total") == expected_total).await?;
            let mut new_chain = media_listener(&server, mime).await?;
            new_chain.read_exact(&mut init).await?;
            assert_eq!(init, &OGG_FLAC_MONO[..162]);
            // All existing listeners receive the entire next chain unchanged.
            let mut headers = vec![0; 162];
            for listener in [&mut first, &mut second, &mut late] {
                timeout(Duration::from_secs(2), listener.read_exact(&mut headers)).await??;
                assert_eq!(headers, &OGG_FLAC_MONO[..162]);
            }
            encoder.write_all(&OGG_FLAC_MONO[162..]).await?;
            let mut remainder = vec![0; OGG_FLAC_MONO.len() - 162];
            for listener in [&mut first, &mut second, &mut late, &mut new_chain] {
                timeout(Duration::from_secs(2), listener.read_exact(&mut remainder)).await??;
                assert_eq!(remainder, &OGG_FLAC_MONO[162..]);
            }
            drop(encoder);
            drop(first);
            drop(second);
            drop(late);
            drop(new_chain);
            until(|| metric(&server.metrics, "active_sources") == 0).await?;
        }
        let capabilities = management(&server, "GET", "/api/server").await?.1;
        assert!(
            capabilities["capabilities"]
                .as_array()
                .ok_or("capabilities missing")?
                .iter()
                .any(|v| v == "ogg-flac")
        );
        server.stop().await?;
    }
    Ok(())
}
#[tokio::test]
async fn malformed_ogg_flac_is_local_and_existing_ogg_codecs_remain_exact() -> TestResult {
    for opus in [
        include_bytes!("../fixtures/audio/opus.ogg").as_slice(),
        include_bytes!("../fixtures/audio/vorbis.ogg").as_slice(),
    ] {
        let mut options = config();
        options.limits.join_bytes = 65536;
        let server = TestServer::start(options).await?;
        let pages = ogg_pages(opus);
        let headers = pages[..2].concat();
        let mut encoder = media_source(&server, "audio/ogg").await?;
        encoder.write_all(&headers).await?;
        until(|| metric(&server.metrics, "bytes_ingested_total") == headers.len() as u64).await?;
        let mut sink = media_listener(&server, "audio/ogg").await?;
        let mut cache = vec![0; headers.len()];
        sink.read_exact(&mut cache).await?;
        assert_eq!(cache, headers);
        let mut bad = TcpStream::connect(server.address).await?;
        let header = source_head("SOURCE", "HTTP/1.0", "")
            .replace("audio/mpeg", "audio/ogg")
            .replace("/station.mp3", "/other.mp3")
            .replace(&auth(SECRET), &auth(&format!("{SECRET}-other")));
        bad.write_all(header.as_bytes()).await?;
        head(&mut bad).await?;
        let mut corrupt = OGG_FLAC[..79].to_vec();
        corrupt[33] = 2;
        // Preserve a valid Ogg CRC, isolate mapping validation.
        let mut crc = 0_u32;
        for (i, byte) in corrupt.iter().enumerate() {
            crc ^= u32::from(if (22..26).contains(&i) { 0 } else { *byte }) << 24;
            for _ in 0..8 {
                crc = (crc << 1) ^ if crc & 0x80000000 != 0 { 0x04c11db7 } else { 0 };
            }
        }
        corrupt[22..26].copy_from_slice(&crc.to_le_bytes());
        bad.write_all(&corrupt).await?;
        let mut closed = Vec::new();
        timeout(Duration::from_secs(2), bad.read_to_end(&mut closed)).await??;
        encoder.write_all(&opus[headers.len()..]).await?;
        let mut audio = vec![0; opus.len() - headers.len()];
        timeout(Duration::from_secs(2), sink.read_exact(&mut audio)).await??;
        assert_eq!(audio, &opus[headers.len()..]);
        drop(bad);
        drop(encoder);
        drop(sink);
        server.stop().await?;
    }
    Ok(())
}

async fn fallback_encoder(server: &TestServer, mime: &str) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.address).await?;
    let headers = source_head("PUT", "HTTP/1.1", "")
        .replace("/station.mp3", "/other.mp3")
        .replace(&auth(SECRET), &auth(&format!("{SECRET}-other")))
        .replace("Test Station", "Backup Station")
        .replace("audio/mpeg", mime);
    socket.write_all(headers.as_bytes()).await?;
    assert!(head(&mut socket).await?.starts_with(b"HTTP/1.0 200"));
    Ok(socket)
}
fn fallback_settings() -> Config {
    let mut settings = drain_settings();
    settings.mounts[0].fallback = Some("/other.mp3".into());
    settings.limits.source_timeout_ms = 10_000;
    settings
}
#[tokio::test]
async fn fallback_http_identity_accounting_incompatible_recovery_and_source_loss() -> TestResult {
    let server = TestServer::start(fallback_settings()).await?;
    let unavailable = request(
        server.address,
        b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(String::from_utf8_lossy(&unavailable).contains("404"));
    assert!(!String::from_utf8_lossy(&unavailable).contains("/other.mp3"));
    let mut backup = fallback_encoder(&server, "audio/mpeg").await?;
    let mut old = TcpStream::connect(server.address).await?;
    old.write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let headers = String::from_utf8(head(&mut old).await?)?.to_lowercase();
    assert!(headers.contains("200 ok"));
    assert!(headers.contains("icy-name: backup station"));
    assert!(headers.contains("content-type: audio/mpeg"));
    backup.write_all(&AUDIO[..4096]).await?;
    let mut bytes = vec![0; 4096];
    timeout(Duration::from_secs(2), old.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, AUDIO[..4096]);
    observe_metric(&server.metrics, "bytes_served_total", 4096).await?;
    let primary_info = management(&server, "GET", "/api/mounts/station.mp3")
        .await?
        .1;
    let backup_info = management(&server, "GET", "/api/mounts/other.mp3").await?.1;
    assert_eq!(primary_info["fallback"], "/other.mp3");
    assert_eq!(primary_info["active_listeners"], 0);
    assert_eq!(primary_info["bytes_served"], 0);
    assert_eq!(backup_info["active_listeners"], 1);
    assert_eq!(backup_info["bytes_served"], 4096);
    assert_eq!(backup_info["bytes_ingested"], 4096);
    assert_eq!(backup_info["source"]["bytes_received"], 4096);
    assert_eq!(backup_info["listeners_accepted_total"], 1);
    assert_eq!(primary_info["listeners_accepted_total"], 0);
    let stats = management(&server, "GET", "/api/stats").await?.1;
    assert_eq!(stats["active_listeners"], 1);
    assert_eq!(stats["bytes_ingested_total"], 4096);
    assert_eq!(stats["listener_media_bytes_sent_total"], 4096);

    let records = management(&server, "GET", "/api/listeners?mount=%2Fother.mp3")
        .await?
        .1;
    assert_eq!(records["items"][0]["requested_mount"], "/station.mp3");
    assert_eq!(records["items"][0]["serving_mount"], "/other.mp3");
    assert_eq!(records["items"][0]["mount"], "/other.mp3");
    assert_eq!(records["items"][0]["bytes_sent"], 4096);
    assert!(
        records["items"][0]["connected_since"]
            .as_str()
            .is_some_and(|s| s.ends_with('Z'))
    );
    assert_eq!(
        metric(&server.metrics, "fallback_listener_admissions_total"),
        1
    );
    // Admission may select another codec, but an existing MP3 response cannot
    // change its MIME or decoder configuration when that primary returns.
    let mut primary = TcpStream::connect(server.address).await?;
    primary
        .write_all(
            source_head("PUT", "HTTP/1.1", "")
                .replace("audio/mpeg", "audio/aac")
                .as_bytes(),
        )
        .await?;
    assert!(head(&mut primary).await?.starts_with(b"HTTP/1.0 200"));
    let mut fresh = migration_listener(&server, "/station.mp3").await?;
    let aac = include_bytes!("../fixtures/audio/aac.adts");
    primary.write_all(&aac[..4096]).await?;
    timeout(Duration::from_secs(2), fresh.read_exact(&mut bytes)).await??;
    backup.write_all(&AUDIO[4096..8192]).await?;
    timeout(Duration::from_secs(2), old.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, AUDIO[4096..8192]);
    drop(backup);
    let mut end = Vec::new();
    timeout(Duration::from_secs(2), old.read_to_end(&mut end)).await??;
    assert!(end.is_empty());
    drop(primary);
    drop(fresh);
    drop(old);
    server.stop().await
}
#[tokio::test]
async fn fallback_actual_ogg_headers_initialization_and_uninitialized_primary() -> TestResult {
    let input = include_bytes!("../fixtures/audio/opus.ogg");
    let pages = ogg_pages(input);
    let mut settings = fallback_settings();
    settings.limits.join_bytes = 65536;
    let server = TestServer::start(settings).await?;
    let mut backup = fallback_encoder(&server, "audio/ogg").await?;
    let active = &input[..input.len() - pages.last().ok_or("Ogg pages")?.len()];
    backup.write_all(active).await?;
    until(|| metric(&server.metrics, "bytes_ingested_total") == active.len() as u64).await?;
    let mut sink = media_listener(&server, "audio/ogg").await?;
    let mut init = vec![0; pages[0].len() + pages[1].len()];
    timeout(Duration::from_secs(2), sink.read_exact(&mut init)).await??;
    assert_eq!(init, [pages[0], pages[1]].concat());
    let response = request(
        server.address,
        b"HEAD /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(
        String::from_utf8_lossy(&response)
            .to_lowercase()
            .contains("content-type: audio/ogg")
    );
    drop(sink);
    drop(backup);
    server.stop().await?;

    let server = TestServer::start(fallback_settings()).await?;
    let primary = media_source(&server, "audio/ogg").await?;
    let _backup = fallback_encoder(&server, "audio/mpeg").await?;
    let mut sink = TcpStream::connect(server.address).await?;
    sink.write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\nIcy-Metadata: 1\r\n\r\n")
        .await?;
    let headers = String::from_utf8(head(&mut sink).await?)?.to_lowercase();
    assert!(headers.contains("content-type: audio/mpeg"));
    assert!(headers.contains("icy-metaint:"));
    assert!(headers.contains("icy-name: backup station"));
    drop(primary);
    drop(sink);
    server.stop().await
}
#[tokio::test]
async fn fallback_serving_limit_and_drain_apply_without_migration() -> TestResult {
    let mut settings = fallback_settings();
    settings.mounts[1].listener_limit = Some(1);
    let server = TestServer::start(settings).await?;
    let mut backup = fallback_encoder(&server, "audio/mpeg").await?;
    let mut sink = TcpStream::connect(server.address).await?;
    sink.write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    assert!(head(&mut sink).await?.starts_with(b"HTTP/1.0 200"));
    let full = request(
        server.address,
        b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(String::from_utf8_lossy(&full).contains("503"));
    assert_eq!(
        management(&server, "POST", "/api/server/drain").await?.0,
        200
    );
    let draining = request(
        server.address,
        b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(String::from_utf8_lossy(&draining).contains("503"));
    backup.write_all(&AUDIO[..4096]).await?;
    let mut bytes = vec![0; 4096];
    timeout(Duration::from_secs(2), sink.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, AUDIO[..4096]);
    drop(sink);
    drop(backup);
    server.stop().await
}

#[tokio::test]
async fn fallback_icy_track_belongs_only_to_serving_generation() -> TestResult {
    let server = TestServer::start(fallback_settings()).await?;
    let mut backup = fallback_encoder(&server, "audio/mpeg").await?;
    let response=request(server.address,format!("GET /api/metadata?mount=%2Fother.mp3&mode=updinfo&song=Backup+track HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\n\r\n",auth(&format!("{SECRET}-other"))).as_bytes()).await?;
    assert!(String::from_utf8_lossy(&response).contains("200"));
    assert!(
        String::from_utf8_lossy(&update_title(&server, "song=Primary+track", SECRET).await?)
            .contains("404")
    );
    let mut icy = icy_listener(&server, "1").await?;
    let mut plain = TcpStream::connect(server.address).await?;
    plain
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    assert!(head(&mut plain).await?.starts_with(b"HTTP/1.0 200"));
    let metadata = read_icy_interval(&mut backup, &mut icy, &mut plain, 1).await?;
    assert_eq!(
        String::from_utf8(metadata)?.trim_end_matches('\0'),
        "StreamTitle='Backup track';"
    );
    drop(backup);
    drop(icy);
    drop(plain);
    server.stop().await
}

fn access_policy(text: &str) -> TestResult<quikcast::config::AccessPolicyConfig> {
    Ok(toml::from_str(text)?)
}
fn global_access(text: &str) -> TestResult<quikcast::config::AccessConfig> {
    Ok(toml::from_str(text)?)
}
async fn access_request(
    server: &TestServer,
    method: &str,
    path: &str,
    headers: &str,
) -> TestResult<Vec<u8>> {
    request(
        server.address,
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n{headers}\r\n").as_bytes(),
    )
    .await
}
async fn access_listener(server: &TestServer, path: &str, headers: &str) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.address).await?;
    socket
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{headers}\r\n").as_bytes())
        .await?;
    assert!(String::from_utf8_lossy(&head(&mut socket).await?).contains("200 OK"));
    Ok(socket)
}
#[tokio::test]
async fn access_denial_precedes_resources_and_head_has_no_admission() -> TestResult {
    let mut settings = drain_settings();
    settings.limits.max_listeners = 1;
    settings.limits.listeners_per_mount = 1;
    settings.access = Some(global_access("user_agent_deny=['exact:blocked-client']")?);
    settings.mounts[0].access = Some(access_policy("user_agent_allow=['prefix:radio/']")?);
    settings.mounts[0].source_access = Some(source_policy("ip_allow=['127.0.0.1']")?);
    let server = TestServer::start(settings).await?;
    // Ingest ignores listener UA rules, including a missing allowed UA.
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    for method in ["GET", "HEAD"] {
        for ua in [
            "User-Agent: blocked-client\r\n",
            "",
            "User-Agent: curl/8\r\n",
        ] {
            let response = access_request(&server, method, "/station.mp3", ua).await?;
            assert!(response.starts_with(b"HTTP/1.1 403"));
            assert_eq!(
                response_body(&response)?,
                if method == "HEAD" {
                    &b""[..]
                } else {
                    &b"Forbidden\n"[..]
                }
            );
        }
    }
    assert_eq!(
        metric(&server.metrics, "listener_access_denied_user_agent_total"),
        6
    );
    assert_eq!(metric(&server.metrics, "listeners_connected_total"), 0);
    assert_eq!(metric(&server.metrics, "active_listeners"), 0);
    assert_eq!(
        metric(&server.metrics, "fallback_listener_admissions_total"),
        0
    );
    assert_eq!(metric(&server.metrics, "admission_rejections_total"), 0);
    assert_eq!(
        management(&server, "GET", "/api/listeners?mount=%2Fstation.mp3")
            .await?
            .1["items"],
        serde_json::json!([])
    );
    let response =
        access_request(&server, "HEAD", "/station.mp3", "User-Agent: radio/1\r\n").await?;
    assert!(String::from_utf8_lossy(&response).contains("200 OK"));
    assert_eq!(response_body(&response)?, b"");
    assert_eq!(metric(&server.metrics, "listeners_connected_total"), 0);
    let live = access_listener(&server, "/station.mp3", "User-Agent: radio/1\r\n").await?;
    assert_eq!(metric(&server.metrics, "active_listeners"), 1);
    assert_eq!(metric(&server.metrics, "listeners_connected_total"), 1);
    let info = management(&server, "GET", "/api/mounts/station.mp3")
        .await?
        .1;
    assert_eq!(info["access"]["user_agent_allow_rules"], 1);
    let info = management(&server, "GET", "/api/server").await?.1;
    assert_eq!(info["access"]["user_agent_deny_rules"], 1);
    assert_eq!(info["geoip_loaded"], true);
    assert_eq!(info["mount_access_enabled"], true);
    assert!(
        info["capabilities"]
            .as_array()
            .ok_or("capabilities missing")?
            .contains(&serde_json::json!("listener-access-control"))
    );
    drop(live);
    server.stop().await
}
#[tokio::test]
async fn access_uses_trusted_resolved_address_and_ignores_spoofing() -> TestResult {
    for trusted in [false, true] {
        let mut settings = config();
        settings.access = Some(global_access(
            "ip_allow=['203.0.113.0/24']\nip_deny=['203.0.113.9']",
        )?);
        if trusted {
            settings.trusted_proxies.ips = vec!["127.0.0.0/8".into()];
        }
        let server = TestServer::start(settings).await?;
        let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
        let denied = access_request(
            &server,
            "GET",
            "/station.mp3",
            "X-Forwarded-For: 203.0.113.9\r\n",
        )
        .await?;
        assert!(denied.starts_with(b"HTTP/1.1 403"));
        for address in ["203.0.113.8", "::ffff:203.0.113.8"] {
            let response = access_request(
                &server,
                "HEAD",
                "/station.mp3",
                &format!("X-Forwarded-For: {address}\r\n"),
            )
            .await?;
            assert!(String::from_utf8_lossy(&response).contains(if trusted {
                "200 OK"
            } else {
                "403 Forbidden"
            }));
        }
        assert_eq!(metric(&server.metrics, "active_listeners"), 0);
        if trusted {
            let live = access_listener(&server, "/station.mp3", "X-Forwarded-For: 203.0.113.8\r\n")
                .await?;
            drop(live);
        }
        server.stop().await?;
    }
    Ok(())
}
#[tokio::test]
async fn access_client_supplied_forwarded_data_cannot_hide_a_denied_address() -> TestResult {
    let mut settings = config();
    proxied(&mut settings);
    settings.access = Some(global_access("ip_deny=['203.0.113.9']")?);
    let server = TestServer::start(settings).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut admitted = Vec::new();
    // What an appending proxy forwards when the client sends its own X-Forwarded-For.
    let line = |value: &str| format!("{FORWARDED}: {value}\r\n");
    for headers in [
        line("garbage, 203.0.113.9"),
        line("\u{e9}, 203.0.113.9"),
        line(&format!("{}203.0.113.9", "198.51.100.1, ".repeat(16))),
        line(&format!("{}, 203.0.113.9", "x".repeat(1100))),
        // HAProxy appends its own header line after the client's.
        line("garbage") + &line("203.0.113.9"),
        line("198.51.100.1") + &line("203.0.113.9"),
    ] {
        let response = access_request(&server, "HEAD", "/station.mp3", &headers).await?;
        if !response.starts_with(b"HTTP/1.1 403") {
            admitted.push(headers.chars().take(60).collect::<String>());
        }
    }
    assert!(
        admitted.is_empty(),
        "denied address admitted: {admitted:#?}"
    );
    server.stop().await
}
#[tokio::test]
async fn access_bundled_country_without_global_table_ipv4_ipv6() -> TestResult {
    let mut settings = drain_settings();
    settings.trusted_proxies.ips = vec!["127.0.0.0/8".into()];
    settings.mounts[0].access = Some(access_policy("countries_allow=['US']")?);
    let server = TestServer::start(settings).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    for (ip, status) in [
        ("8.8.8.8", "200 OK"),
        ("2001:4860:4860::8888", "200 OK"),
        ("81.2.69.160", "403 Forbidden"),
        ("10.1.2.3", "403 Forbidden"),
    ] {
        let response = access_request(
            &server,
            "HEAD",
            "/station.mp3",
            &format!("X-Forwarded-For: {ip}\r\n"),
        )
        .await?;
        assert!(String::from_utf8_lossy(&response).contains(status), "{ip}");
    }
    server.stop().await
}
#[tokio::test]
async fn access_country_global_ua_mount_country_and_private_unknown() -> TestResult {
    let mut settings = drain_settings();
    settings.trusted_proxies.ips = vec!["127.0.0.0/8".into()];
    let mut access = global_access("user_agent_allow=['exact:radio']")?;
    access.geoip_database = Some(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fixtures/geoip/GeoIP2-Country-Test.mmdb"
        )
        .into(),
    );
    settings.access = Some(access);
    settings.mounts[0].access = Some(access_policy("countries_allow=['gb']")?);
    let server = TestServer::start(settings).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    for ip in ["2001:218::1", "192.0.2.1", "10.1.2.3"] {
        for method in ["GET", "HEAD"] {
            assert!(
                access_request(
                    &server,
                    method,
                    "/station.mp3",
                    &format!("User-Agent: radio\r\nX-Forwarded-For: {ip}\r\n")
                )
                .await?
                .starts_with(b"HTTP/1.1 403")
            );
        }
    }
    assert_eq!(
        metric(&server.metrics, "listener_access_denied_geo_total"),
        6
    );
    let response = access_request(
        &server,
        "HEAD",
        "/station.mp3",
        "User-Agent: radio\r\nX-Forwarded-For: 81.2.69.160\r\n",
    )
    .await?;
    assert!(String::from_utf8_lossy(&response).contains("200 OK"));
    let live = access_listener(
        &server,
        "/station.mp3",
        "User-Agent: radio\r\nX-Forwarded-For: 81.2.69.160\r\n",
    )
    .await?;
    let info = management(&server, "GET", "/api/server").await?.1;
    assert_eq!(info["geoip_loaded"], true);
    assert!(!info.to_string().contains(".mmdb"));
    let info = management(&server, "GET", "/api/mounts/station.mp3")
        .await?
        .1;
    assert_eq!(info["access"]["countries_allow"], serde_json::json!(["GB"]));
    drop(live);
    server.stop().await
}
#[tokio::test]
async fn access_fallback_requested_policy_identity_head_and_serving_capacity() -> TestResult {
    let mut settings = fallback_settings();
    settings.limits.max_listeners = 1;
    settings.limits.listeners_per_mount = 1;
    settings.mounts[0].access = Some(access_policy("user_agent_allow=['exact:radio']")?);
    settings.mounts[1].access = Some(access_policy("ip_deny=['127.0.0.0/8']")?);
    let server = TestServer::start(settings).await?;
    let mut backup = fallback_encoder(&server, "audio/mpeg").await?;
    let retained = metric(&server.metrics, "retained_audio_allocation_bytes");
    for (path, ua) in [
        ("/station.mp3", ""),
        ("/other.mp3", "User-Agent: radio\r\n"),
    ] {
        for method in ["GET", "HEAD"] {
            assert!(
                access_request(&server, method, path, ua)
                    .await?
                    .starts_with(b"HTTP/1.1 403")
            );
        }
    }
    assert_eq!(metric(&server.metrics, "active_listeners"), 0);
    assert_eq!(metric(&server.metrics, "listeners_connected_total"), 0);
    assert_eq!(
        metric(&server.metrics, "fallback_listener_admissions_total"),
        0
    );
    assert_eq!(
        metric(&server.metrics, "retained_audio_allocation_bytes"),
        retained
    );
    for path in ["/station.mp3", "/other.mp3"] {
        assert_eq!(
            management(&server, "GET", &format!("/api/mounts{}", path))
                .await?
                .1["active_listeners"],
            0
        );
    }
    let response = access_request(&server, "HEAD", "/station.mp3", "User-Agent: radio\r\n").await?;
    assert!(String::from_utf8_lossy(&response).contains("icy-name: Backup Station"));
    assert_eq!(
        metric(&server.metrics, "fallback_listener_admissions_total"),
        0
    );
    let mut live = access_listener(&server, "/station.mp3", "User-Agent: radio\r\n").await?;
    backup.write_all(&AUDIO[..4096]).await?;
    let mut audio = vec![0; 4096];
    timeout(Duration::from_secs(2), live.read_exact(&mut audio)).await??;
    assert_eq!(audio, AUDIO[..4096]);
    let records = management(&server, "GET", "/api/listeners?mount=%2Fother.mp3")
        .await?
        .1;
    assert_eq!(records["items"][0]["requested_mount"], "/station.mp3");
    assert_eq!(records["items"][0]["serving_mount"], "/other.mp3");
    assert_eq!(
        metric(&server.metrics, "fallback_listener_admissions_total"),
        1
    );
    assert_eq!(metric(&server.metrics, "active_listeners"), 1);
    let exhausted = access_request(&server, "GET", "/station.mp3", "User-Agent: radio\r\n").await?;
    assert!(exhausted.starts_with(b"HTTP/1.1 503"));
    drop(live);
    server.stop().await
}
#[tokio::test]
async fn access_drain_get_wins_head_keeps_policy() -> TestResult {
    let mut settings = drain_settings();
    settings.access = Some(global_access("user_agent_deny=['exact:blocked']")?);
    let server = TestServer::start(settings).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    assert_eq!(
        management(&server, "POST", "/api/server/drain").await?.0,
        200
    );
    let response =
        access_request(&server, "GET", "/station.mp3", "User-Agent: blocked\r\n").await?;
    assert!(response.starts_with(b"HTTP/1.1 503"));
    assert_eq!(response_body(&response)?, b"Server draining\n");
    assert_eq!(
        metric(&server.metrics, "listener_access_denied_user_agent_total"),
        0
    );
    assert!(
        access_request(&server, "HEAD", "/station.mp3", "User-Agent: blocked\r\n")
            .await?
            .starts_with(b"HTTP/1.1 403")
    );
    assert!(
        String::from_utf8_lossy(&access_request(&server, "HEAD", "/station.mp3", "").await?)
            .contains("200 OK")
    );
    assert_eq!(metric(&server.metrics, "active_listeners"), 0);
    server.stop().await
}
#[tokio::test]
async fn access_hls_global_policy_only_and_internal_ingest_is_exempt() -> TestResult {
    let mut settings = config();
    settings.hls = Some(hls_settings());
    settings.access = Some(global_access("user_agent_deny=['exact:blocked']")?);
    settings.mounts[0].access = Some(access_policy("ip_deny=['127.0.0.0/8']")?);
    settings.mounts[0].source_access = Some(toml::from_str("ip_deny=['127.0.0.0/8']")?);
    let server = TestServer::start(settings).await?;
    for method in ["GET", "HEAD"] {
        assert!(
            access_request(
                &server,
                method,
                "/hls/test/index.m3u8",
                "User-Agent: blocked\r\n"
            )
            .await?
            .starts_with(b"HTTP/1.1 403")
        );
        // No stream exists; an allowed request reaches the ordinary HLS 404.
        assert!(
            access_request(&server, method, "/hls/test/index.m3u8", "")
                .await?
                .starts_with(b"HTTP/1.1 404")
        );
    }
    let path = "/internal/v1/hls/streams/acl";
    let stream = generation(
        &hls_api(
            &server,
            "PUT",
            path,
            None,
            None,
            None,
            b"",
            "User-Agent: blocked\r\n",
        )
        .await?,
    )?;
    let rendpath = format!("{path}/renditions/aac");
    let rendition = generation(
        &hls_api(
            &server,
            "PUT",
            &rendpath,
            Some(stream),
            None,
            Some("application/json"),
            br#"{"target_duration":3,"window_segments":6,"bandwidth":96000,"codecs":"mp4a.40.2"}"#,
            "User-Agent: blocked\r\n",
        )
        .await?,
    )?;
    let segment = include_bytes!("../fixtures/hls/tone-0.ts");
    assert!(
        hls_api(
            &server,
            "PUT",
            &format!("{rendpath}/segments/0"),
            Some(stream),
            Some(rendition),
            Some("video/mp2t"),
            segment,
            "X-HLS-Duration-Ms: 2000\r\nUser-Agent: blocked\r\n"
        )
        .await?
        .starts_with(b"HTTP/1.1 201")
    );
    assert!(
        hls_api(
            &server,
            "PUT",
            &format!("{rendpath}/publication"),
            Some(stream),
            Some(rendition),
            Some("application/json"),
            &description(0, 0, 0, false),
            "User-Agent: blocked\r\n"
        )
        .await?
        .starts_with(b"HTTP/1.1 200")
    );
    for path in [
        "/hls/acl/aac/index.m3u8".to_owned(),
        format!("/hls/acl/aac/{rendition}-0.ts"),
    ] {
        assert!(
            access_request(&server, "GET", &path, "User-Agent: blocked\r\n")
                .await?
                .starts_with(b"HTTP/1.1 403")
        );
        assert!(
            access_request(&server, "HEAD", &path, "")
                .await?
                .starts_with(b"HTTP/1.1 200")
        );
        let response = access_request(&server, "GET", &path, "").await?;
        assert!(response.starts_with(b"HTTP/1.1 200"));
        if path.ends_with(".ts") {
            assert_eq!(response_body(&response)?, segment);
        }
    }
    assert_eq!(
        metric(&server.metrics, "listener_access_denied_user_agent_total"),
        4
    );
    assert_eq!(
        metric(&server.metrics, "listener_access_denied_ip_total"),
        0
    );
    let response = request(server.admin, b"PUT /internal/v1/hls/streams/acl HTTP/1.1\r\nHost: localhost\r\nUser-Agent: blocked\r\nContent-Length: 0\r\n\r\n").await?;
    assert!(response.starts_with(b"HTTP/1.1 401"));
    assert_eq!(metric(&server.metrics, "active_listeners"), 0);
    server.stop().await
}

fn source_policy(text: &str) -> TestResult<quikcast::config::SourceAccessConfig> {
    Ok(toml::from_str(text)?)
}
#[tokio::test]
async fn source_access_denied_all_framings_expect_auth_and_resources() -> TestResult {
    let mut settings = drain_settings();
    settings.mounts[0].source_access = Some(source_policy(
        "ip_allow=['127.0.0.0/8']\nip_deny=['127.0.0.1']",
    )?);
    let server = TestServer::start(settings).await?;
    let cases = [
        ("PUT", "HTTP/1.1", ""),
        ("SOURCE", "ICE/1.0", ""),
        ("PUT", "HTTP/1.1", "Expect: 100-continue\r\n"),
        ("SOURCE", "ICE/1.0", "Expect: 100-continue\r\n"),
        (
            "PUT",
            "HTTP/1.1",
            "Content-Length: 4096\r\nExpect: 100-continue\r\n",
        ),
        (
            "PUT",
            "HTTP/1.1",
            "Transfer-Encoding: chunked\r\nExpect: 100-continue\r\n",
        ),
        ("PUT", "HTTP/1.1", "Content-Length: 4096\r\n"),
        ("PUT", "HTTP/1.1", "Transfer-Encoding: chunked\r\n"),
    ];
    for (method, version, extra) in cases {
        for correct_password in [true, false] {
            let mut headers = source_head(method, version, extra);
            if !correct_password {
                headers = headers.replace(&auth(SECRET), &auth("wrong-password"));
            }
            // Send only headers. A denied framed/Expect request must finish without its body.
            let response = request(server.address, headers.as_bytes()).await?;
            let text = String::from_utf8_lossy(&response);
            assert!(text.contains("403 Forbidden"), "{text}");
            assert!(!text.contains("100 Continue"), "{text}");
            assert!(!text.to_ascii_lowercase().contains("www-authenticate"));
            assert_eq!(response_body(&response)?, b"Forbidden\n");
            for counter in [
                "active_sources",
                "source_connections_total",
                "active_listeners",
                "listeners_connected_total",
                "retained_audio_allocation_bytes",
                "source_auth_duration_seconds_count",
                "admission_rejections_total",
                "fallback_listener_admissions_total",
            ] {
                assert_eq!(metric(&server.metrics, counter), 0, "{counter}");
            }
            let info = management(&server, "GET", "/api/mounts/station.mp3")
                .await?
                .1;
            assert_eq!(
                management(&server, "GET", "/api/stats").await?.1["authentication_failures"],
                0
            );
            assert!(info["source"].is_null());
            assert_eq!(info["active_listeners"], 0);
        }
    }
    assert_eq!(metric(&server.metrics, "source_access_denied_ip_total"), 16);
    let info = management(&server, "GET", "/api/mounts/station.mp3")
        .await?
        .1;
    assert_eq!(info["source_access"]["ip_allow_rules"], 1);
    assert_eq!(info["source_access"]["ip_deny_rules"], 1);
    assert!(!info.to_string().contains(SECRET));
    assert!(!info.to_string().contains("127.0.0.1"));
    let info = management(&server, "GET", "/api/server").await?.1;
    assert!(
        info["capabilities"]
            .as_array()
            .ok_or("capabilities missing")?
            .contains(&serde_json::json!("source-ip-access-control"))
    );
    // An ACL on this mount does not block encoder admission to a different mount.
    let _other = fallback_encoder(&server, "audio/mpeg").await?;
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    server.stop().await
}
#[tokio::test]
async fn source_access_allowed_raw_put_source_auth_and_duplicate() -> TestResult {
    for (method, version) in [("PUT", "HTTP/1.1"), ("SOURCE", "ICE/1.0")] {
        let mut settings = drain_settings();
        settings.mounts[0].source_access = Some(source_policy("ip_allow=['127.0.0.1']")?);
        let server = TestServer::start(settings).await?;
        let bad = source_head(method, version, "").replace(&auth(SECRET), &auth("wrong-password"));
        assert!(
            String::from_utf8_lossy(&request(server.address, bad.as_bytes()).await?)
                .contains("401 Unauthorized")
        );
        assert_eq!(
            management(&server, "GET", "/api/stats").await?.1["authentication_failures"],
            1
        );
        assert_eq!(metric(&server.metrics, "source_access_denied_ip_total"), 0);
        let mut encoder = source(&server, method, version).await?;
        assert!(
            String::from_utf8_lossy(
                &request(server.address, source_head(method, version, "").as_bytes()).await?
            )
            .contains("409 Conflict")
        );
        let mut reader = listener(&server).await?;
        encoder.write_all(&AUDIO[..4096]).await?;
        let mut received = vec![0; 4096];
        timeout(Duration::from_secs(2), reader.read_exact(&mut received)).await??;
        assert_eq!(received, AUDIO[..4096]);
        assert_eq!(metric(&server.metrics, "active_sources"), 1);
        assert_eq!(metric(&server.metrics, "source_connections_total"), 1);
        server.stop().await?;
    }
    Ok(())
}
#[tokio::test]
async fn source_access_allow_miss_put_and_legacy_source() -> TestResult {
    let mut settings = config();
    settings.mounts[0].source_access =
        Some(source_policy("ip_allow=['203.0.113.20','2001:db8::10']")?);
    let server = TestServer::start(settings).await?;
    for (method, version) in [("PUT", "HTTP/1.1"), ("SOURCE", "ICE/1.0")] {
        let response = request(server.address, source_head(method, version, "").as_bytes()).await?;
        assert!(String::from_utf8_lossy(&response).contains("403 Forbidden"));
    }
    assert_eq!(metric(&server.metrics, "source_access_denied_ip_total"), 2);
    assert_eq!(
        metric(&server.metrics, "retained_audio_allocation_bytes"),
        0
    );
    assert_eq!(metric(&server.metrics, "source_connections_total"), 0);
    server.stop().await
}
#[tokio::test]
async fn source_access_allowed_expect_raw_length_chunked_and_legacy() -> TestResult {
    for (method, version, framing) in [
        ("PUT", "HTTP/1.1", "raw"),
        ("SOURCE", "ICE/1.0", "raw"),
        ("PUT", "HTTP/1.1", "length"),
        ("PUT", "HTTP/1.1", "chunked"),
    ] {
        let mut settings = config();
        settings.mounts[0].source_access = Some(source_policy("ip_allow=['127.0.0.0/8']")?);
        let server = TestServer::start(settings).await?;
        let framing_header = match framing {
            "length" => format!("Content-Length: {}\r\n", AUDIO.len()),
            "chunked" => "Transfer-Encoding: chunked\r\n".into(),
            _ => String::new(),
        };
        let mut encoder = TcpStream::connect(server.address).await?;
        encoder
            .write_all(
                source_head(
                    method,
                    version,
                    &format!("Expect: 100-continue\r\n{framing_header}"),
                )
                .as_bytes(),
            )
            .await?;
        assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.1 100"));
        if framing == "raw" {
            assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.0 200"));
        }
        until(|| metric(&server.metrics, "active_sources") == 1).await?;
        let mut reader = listener(&server).await?;
        if framing == "chunked" {
            encoder
                .write_all(format!("{:x}\r\n", 4096).as_bytes())
                .await?;
        }
        encoder.write_all(&AUDIO[..4096]).await?;
        if framing == "chunked" {
            encoder.write_all(b"\r\n").await?;
        }
        let mut received = vec![0; 4096];
        timeout(Duration::from_secs(2), reader.read_exact(&mut received)).await??;
        assert_eq!(received, AUDIO[..4096]);
        if framing == "length" {
            encoder.write_all(&AUDIO[4096..]).await?;
        }
        if framing == "chunked" {
            encoder.write_all(b"0\r\n\r\n").await?;
        }
        if framing != "raw" {
            assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.1 200"));
        }
        assert_eq!(metric(&server.metrics, "source_access_denied_ip_total"), 0);
        assert_eq!(metric(&server.metrics, "source_connections_total"), 1);
        server.stop().await?;
    }
    Ok(())
}
#[tokio::test]
async fn source_access_proxy_resolution_spoofing_mapped_and_ipv6() -> TestResult {
    for trusted in [true, false] {
        let mut settings = drain_settings();
        settings.limits.source_timeout_ms = 10_000;
        settings.mounts[0].source_access = Some(source_policy(
            "ip_allow=['203.0.113.0/24','2001:db8::/32']\nip_deny=['203.0.113.9','2001:db8::9']",
        )?);
        if trusted {
            settings.trusted_proxies.ips = vec!["127.0.0.1".into()];
        }
        let server = TestServer::start(settings).await?;
        for (method, version) in [("PUT", "HTTP/1.1"), ("SOURCE", "ICE/1.0")] {
            for ip in [
                "203.0.113.8",
                "::ffff:203.0.113.8",
                "2001:db8::8",
                "203.0.113.9",
                "::ffff:203.0.113.9",
                "2001:db8::9",
                "198.51.100.1",
            ] {
                let mut encoder = TcpStream::connect(server.address).await?;
                encoder
                    .write_all(
                        source_head(method, version, &format!("X-Forwarded-For: {ip}\r\n"))
                            .as_bytes(),
                    )
                    .await?;
                let response = head(&mut encoder).await?;
                let allowed =
                    trusted && ["203.0.113.8", "::ffff:203.0.113.8", "2001:db8::8"].contains(&ip);
                assert!(String::from_utf8_lossy(&response).contains(if allowed {
                    "200 OK"
                } else {
                    "403 Forbidden"
                }));
                if allowed {
                    let info = management(&server, "GET", "/api/sources/station.mp3")
                        .await?
                        .1;
                    assert_eq!(
                        info["connection"]["client_ip"],
                        if ip.starts_with("::ffff:") {
                            "203.0.113.8"
                        } else {
                            ip
                        }
                    );
                }
                drop(encoder);
                until(|| metric(&server.metrics, "active_sources") == 0).await?;
            }
        }
        assert_eq!(
            metric(&server.metrics, "source_access_denied_ip_total"),
            if trusted { 8 } else { 14 }
        );
        server.stop().await?;
    }
    Ok(())
}
#[tokio::test]
async fn source_access_metadata_listener_and_fallback_are_independent() -> TestResult {
    let mut settings = fallback_settings();
    settings.trusted_proxies.ips = vec!["127.0.0.1".into()];
    settings.mounts[0].source_access = Some(source_policy("ip_deny=['127.0.0.0/8']")?);
    settings.mounts[1].source_access = Some(source_policy("ip_allow=['203.0.113.20']")?);
    let server = TestServer::start(settings).await?;
    assert!(
        String::from_utf8_lossy(
            &request(
                server.address,
                source_head("PUT", "HTTP/1.1", "").as_bytes()
            )
            .await?
        )
        .contains("403 Forbidden")
    );
    let mut backup = TcpStream::connect(server.address).await?;
    let headers = source_head("PUT", "HTTP/1.1", "X-Forwarded-For: 203.0.113.20\r\n")
        .replace("/station.mp3", "/other.mp3")
        .replace(&auth(SECRET), &auth(&format!("{SECRET}-other")));
    backup.write_all(headers.as_bytes()).await?;
    assert!(head(&mut backup).await?.starts_with(b"HTTP/1.0 200"));
    // Metadata caller's loopback IP would fail backup source allow, but metadata uses credentials.
    let metadata = format!(
        "GET /api/metadata?mount=%2Fother.mp3&mode=updinfo&song=ACL HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\n\r\n",
        auth(&format!("{SECRET}-other"))
    );
    assert!(
        request(server.address, metadata.as_bytes())
            .await?
            .starts_with(b"HTTP/1.1 200")
    );
    let mut fallback = listener(&server).await?;
    let mut direct = access_listener(&server, "/other.mp3", "").await?;
    backup.write_all(&AUDIO[..4096]).await?;
    for reader in [&mut fallback, &mut direct] {
        let mut audio = vec![0; 4096];
        timeout(Duration::from_secs(2), reader.read_exact(&mut audio)).await??;
        assert_eq!(audio, AUDIO[..4096]);
    }
    assert_eq!(metric(&server.metrics, "source_access_denied_ip_total"), 1);
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    assert_eq!(metric(&server.metrics, "active_listeners"), 2);
    assert_eq!(
        metric(&server.metrics, "fallback_listener_admissions_total"),
        1
    );
    server.stop().await
}
#[tokio::test]
async fn source_access_drain_wins_before_acl_auth_and_continue() -> TestResult {
    let mut settings = drain_settings();
    settings.mounts[0].source_access = Some(source_policy("ip_deny=['127.0.0.1']")?);
    let server = TestServer::start(settings).await?;
    assert_eq!(
        management(&server, "POST", "/api/server/drain").await?.0,
        200
    );
    for (method, version, extra) in [
        ("PUT", "HTTP/1.1", ""),
        ("SOURCE", "ICE/1.0", ""),
        ("PUT", "HTTP/1.1", "Transfer-Encoding: chunked\r\n"),
    ] {
        let response = request(
            server.address,
            source_head(method, version, &format!("Expect: 100-continue\r\n{extra}")).as_bytes(),
        )
        .await?;
        assert!(String::from_utf8_lossy(&response).contains("503 Service Unavailable"));
        assert!(!String::from_utf8_lossy(&response).contains("100 Continue"));
        assert_eq!(response_body(&response)?, b"Server draining\n");
    }
    assert_eq!(metric(&server.metrics, "source_access_denied_ip_total"), 0);
    assert_eq!(metric(&server.metrics, "drain_rejections_total"), 3);
    assert_eq!(metric(&server.metrics, "active_sources"), 0);
    server.stop().await
}

#[path = "support/signed.rs"]
mod signed;
#[tokio::test]
async fn signed_continuous_auth_precedes_fallback_and_preserves_expired_listener() -> TestResult {
    let key = signed::KeyFile::new()?;
    let mut c = config();
    c.limits.source_timeout_ms = 10_000;
    c.limits.write_timeout_ms = 10_000;
    c.mounts[0].listener_auth = key.config();
    c.mounts[0].fallback = Some("/other.mp3".into());
    c.mounts[1].listener_auth = key.config();
    let server = TestServer::start(c).await?;
    let mut encoder = fallback_encoder(&server, "audio/mpeg").await?;
    let expires = signed::now()? + 1;
    let q = signed::query(signed::KEY, "/station.mp3", expires)?;
    let invalid = [
        String::new(),
        signed::query(signed::KEY, "/other.mp3", expires)?,
        signed::query(signed::KEY, "/station.mp3", signed::now()? - 1)?,
        signed::query(signed::KEY, "/station.mp3", signed::now()? + 1000)?,
        format!("{q}&sig=x"),
        format!("{q}&expires=1"),
    ];
    for bad in &invalid {
        for method in ["GET", "HEAD"] {
            let reply = request(
                server.address,
                format!("{method} /station.mp3?{bad} HTTP/1.0\r\n\r\n").as_bytes(),
            )
            .await?;
            assert!(reply.starts_with(b"HTTP/1.0 403"));
            if method == "HEAD" {
                assert!(reply.ends_with(b"\r\n\r\n"));
            }
        }
    }
    assert_eq!(metric(&server.metrics, "listeners_connected_total"), 0);
    assert_eq!(metric(&server.metrics, "active_listeners"), 0);
    assert_eq!(
        metric(&server.metrics, "listener_signed_auth_denied_total"),
        12
    );
    let mut listener = TcpStream::connect(server.address).await?;
    listener
        .write_all(format!("GET /%73tation.mp3?{q}&ignored=1 HTTP/1.0\r\n\r\n").as_bytes())
        .await?;
    assert!(head(&mut listener).await?.starts_with(b"HTTP/1.0 200"));
    encoder.write_all(&AUDIO[..4096]).await?;
    let mut first = [0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut first)).await??;
    assert_eq!(&first, &AUDIO[..4096]);
    while signed::now()? <= expires {
        sleep(Duration::from_millis(50)).await;
    }
    encoder.write_all(&AUDIO[..4096]).await?;
    let mut audio = [0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut audio)).await??;
    assert_eq!(&audio, &AUDIO[..4096]);
    let denied = request(
        server.address,
        format!("GET /station.mp3?{q} HTTP/1.0\r\n\r\n").as_bytes(),
    )
    .await?;
    assert!(denied.starts_with(b"HTTP/1.0 403"));
    drop(listener);
    drop(encoder);
    server.stop().await
}
#[tokio::test]
async fn public_requested_mount_owns_auth_and_acl_remains_authoritative() -> TestResult {
    let key = signed::KeyFile::new()?;
    let mut c = config();
    c.mounts[0].fallback = Some("/other.mp3".into());
    c.mounts[1].listener_auth = key.config();
    let server = TestServer::start(c).await?;
    let mut encoder = fallback_encoder(&server, "audio/mpeg").await?;
    encoder.write_all(&AUDIO[..4096]).await?;
    until(|| metric(&server.metrics, "bytes_ingested_total") >= 4096).await?;
    let mut stream = TcpStream::connect(server.address).await?;
    stream
        .write_all(b"GET /station.mp3 HTTP/1.0\r\n\r\n")
        .await?;
    assert!(head(&mut stream).await?.starts_with(b"HTTP/1.0 200"));
    drop(stream);
    drop(encoder);
    server.stop().await?;
    let mut c = config();
    c.mounts[0].listener_auth = key.config();
    c.mounts[0].access = Some(toml::from_str("ip_deny=['127.0.0.1']")?);
    let server = TestServer::start(c).await?;
    let q = signed::query(signed::KEY, "/station.mp3", signed::now()? + 30)?;
    let denied = request(
        server.address,
        format!("GET /station.mp3?{q} HTTP/1.0\r\n\r\n").as_bytes(),
    )
    .await?;
    assert!(denied.starts_with(b"HTTP/1.0 403"));
    assert_eq!(
        metric(&server.metrics, "listener_signed_auth_denied_total"),
        0
    );
    assert_eq!(
        metric(&server.metrics, "listener_access_denied_ip_total"),
        1
    );
    server.stop().await
}

#[tokio::test]
async fn declared_mount_fills_station_headers_the_encoder_omits() -> TestResult {
    let mut c = config();
    c.sources.defaults.name = Some("Default Name".into());
    c.sources.defaults.description = Some("Today’s café mix".into());
    c.sources.defaults.genre = Some("Various".into());
    c.mounts[0].genre = Some("Électro".into());
    c.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        token_file: None,
        ..Default::default()
    });
    let server = TestServer::start(c).await?;
    for (extra, description, genre) in [
        ("", "Today’s café mix", "Électro"),
        (
            "Ice-Description: Encoder’s own\r\nIce-Genre: Jazz\r\n",
            "Encoder’s own",
            "Jazz",
        ),
    ] {
        let mut encoder = TcpStream::connect(server.address).await?;
        encoder
            .write_all(source_head("PUT", "HTTP/1.1", extra).as_bytes())
            .await?;
        assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.0 200 OK"));
        until(|| metric(&server.metrics, "active_sources") == 1).await?;
        let mut listener = TcpStream::connect(server.address).await?;
        listener
            .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await?;
        let response = String::from_utf8(head(&mut listener).await?)?;
        for line in [
            "icy-name: Test Station".to_owned(),
            format!("icy-description: {description}"),
            format!("icy-genre: {genre}"),
        ] {
            assert!(response.contains(&line), "{line} missing from {response}");
        }
        let (_, info) = management(&server, "GET", "/api/mounts/station.mp3").await?;
        assert_eq!(
            info["source"]["source_metadata"]["description"],
            description
        );
        assert_eq!(info["source"]["source_metadata"]["genre"], genre);
        drop((encoder, listener));
        until(|| metric(&server.metrics, "active_sources") == 0).await?;
    }
    server.stop().await
}

fn dynamic_config() -> Config {
    let mut c = config();
    c.sources.allow_dynamic_mounts = true;
    c.sources.secret = Some(SECRET.into());
    c.sources.defaults.name = Some("Dynamic Default".into());
    c.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        token_file: None,
        ..Default::default()
    });
    c
}

#[tokio::test]
async fn dynamic_streams_raw_legacy_and_framed_share_fanout_and_inspection() -> TestResult {
    let server = TestServer::start(dynamic_config()).await?;
    for (method, version, framing) in [
        ("PUT", "HTTP/1.1", ""),
        ("SOURCE", "ICE/1.0", ""),
        ("PUT", "HTTP/1.1", "Transfer-Encoding: chunked\r\n"),
    ] {
        let mut encoder = TcpStream::connect(server.address).await?;
        encoder.write_all(format!("{method} /undeclared {version}\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\nExpect: 100-continue\r\n{framing}\r\n", auth(SECRET)).as_bytes()).await?;
        assert!(
            head(&mut encoder)
                .await?
                .starts_with(b"HTTP/1.1 100 Continue")
        );
        if framing.is_empty() {
            assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.0 200 OK"));
        }
        until(|| metric(&server.metrics, "active_sources") == 1).await?;
        let conflict = request(
            server.address,
            source_head("PUT", "HTTP/1.1", "Expect: 100-continue\r\n")
                .replace("/station.mp3", "/undeclared")
                .as_bytes(),
        )
        .await?;
        assert!(conflict.starts_with(b"HTTP/1.0 409"));
        assert!(!String::from_utf8(conflict)?.contains("100 Continue"));
        let update = request(server.address, format!("GET /api/metadata?mount=/undeclared&mode=updinfo&song=Dynamic%20Track HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Length: 0\r\n\r\n", auth(SECRET)).as_bytes()).await?;
        assert!(update.starts_with(b"HTTP/1.1 200"));
        let (status, source) = management(&server, "GET", "/api/sources/undeclared").await?;
        assert_eq!(status, 200);
        assert_eq!(source["track"]["title"], "Dynamic Track");
        let (status, info) = management(&server, "GET", "/api/mounts/undeclared").await?;
        assert_eq!(status, 200);
        assert_eq!(info["dynamic"], true);
        assert_eq!(info["source"]["source_metadata"]["name"], "Dynamic Default");
        assert!(!info.to_string().contains(SECRET));
        assert_eq!(
            management(&server, "GET", "/api/mounts/station.mp3")
                .await?
                .1["dynamic"],
            false
        );
        let (_, mounts) = management(&server, "GET", "/api/mounts").await?;
        assert!(
            mounts
                .as_array()
                .ok_or("mount array")?
                .iter()
                .any(|m| m["path"] == "/undeclared" && m["dynamic"] == true)
        );
        let mut listener = TcpStream::connect(server.address).await?;
        listener
            .write_all(b"GET /undeclared HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await?;
        let response = String::from_utf8(head(&mut listener).await?)?;
        assert!(response.starts_with("HTTP/1.0 200 OK"));
        assert!(
            response
                .to_lowercase()
                .contains("icy-name: dynamic default")
        );
        let (_, listeners) = management(&server, "GET", "/api/listeners?mount=/undeclared").await?;
        assert_eq!(
            listeners["items"].as_array().ok_or("listener items")?.len(),
            1
        );
        if framing.is_empty() {
            encoder.write_all(AUDIO).await?;
        } else {
            encoder
                .write_all(format!("{:x}\r\n", AUDIO.len()).as_bytes())
                .await?;
            encoder.write_all(AUDIO).await?;
            encoder.write_all(b"\r\n").await?;
        }
        let mut received = vec![0; AUDIO.len()];
        timeout(Duration::from_secs(2), listener.read_exact(&mut received)).await??;
        assert_eq!(received, AUDIO);
        if !framing.is_empty() {
            encoder.write_all(b"0\r\n\r\n").await?;
            assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.1 200"));
        }
        drop(encoder);
        let mut end = Vec::new();
        timeout(Duration::from_secs(2), listener.read_to_end(&mut end)).await??;
        drop(listener);
        until(|| {
            metric(&server.metrics, "active_sources") == 0
                && metric(&server.metrics, "active_listeners") == 0
        })
        .await?;
        assert_eq!(
            management(&server, "GET", "/api/mounts/undeclared")
                .await?
                .0,
            404
        );
    }
    assert_eq!(metric(&server.metrics, "source_connections_total"), 3);
    assert_eq!(
        metric(&server.metrics, "bytes_ingested_total"),
        3 * AUDIO.len() as u64
    );
    assert_eq!(
        metric(&server.metrics, "bytes_served_total"),
        3 * AUDIO.len() as u64
    );
    server.stop().await
}

#[tokio::test]
async fn dynamic_expect_rejections_precede_body_and_global_listener_acl_applies() -> TestResult {
    let mut c = dynamic_config();
    c.access = Some(toml::from_str("ip_deny=['127.0.0.1']")?);
    let server = TestServer::start(c).await?;
    for path in [
        "/unknown",
        "/bad//path",
        "/bad%zz",
        "/api/claimed",
        "/metrics",
    ] {
        for framing in [
            "",
            "Content-Length: 10000\r\n",
            "Transfer-Encoding: chunked\r\n",
        ] {
            let reply = request(server.address, format!("PUT {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\nExpect: 100-continue\r\n{framing}\r\n", auth("wrong-password")).as_bytes()).await?;
            let reply = String::from_utf8(reply)?;
            assert!(!reply.contains("100 Continue"), "{reply}");
            assert!(!reply.contains("200 OK"), "{reply}");
        }
    }
    assert_eq!(
        management(&server, "GET", "/api/mounts")
            .await?
            .1
            .as_array()
            .ok_or("mounts")?
            .len(),
        2
    );
    let mut encoder = TcpStream::connect(server.address).await?;
    encoder
        .write_all(
            source_head("PUT", "HTTP/1.1", "")
                .replace("/station.mp3", "/dance")
                .as_bytes(),
        )
        .await?;
    assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.0 200"));
    let response = request(
        server.address,
        b"GET /dance HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(response.starts_with(b"HTTP/1.1 403"));
    drop(encoder);
    server.stop().await
}

#[tokio::test]
async fn dynamic_disabled_keeps_unknown_rejection_and_static_admission() -> TestResult {
    let mut c = dynamic_config();
    c.sources.allow_dynamic_mounts = false;
    let server = TestServer::start(c).await?;
    let response = request(
        server.address,
        source_head("PUT", "HTTP/1.1", "Expect: 100-continue\r\n")
            .replace("/station.mp3", "/unknown")
            .as_bytes(),
    )
    .await?;
    assert!(response.starts_with(b"HTTP/1.0 404"));
    assert!(!String::from_utf8(response)?.contains("100 Continue"));
    let encoder = source(&server, "PUT", "HTTP/1.1").await?;
    drop(encoder);
    server.stop().await
}

#[tokio::test]
async fn dynamic_drain_and_administrative_disconnect_use_normal_lifecycle() -> TestResult {
    let server = TestServer::start(dynamic_config()).await?;
    let mut encoder = TcpStream::connect(server.address).await?;
    encoder
        .write_all(
            source_head("PUT", "HTTP/1.1", "")
                .replace("/station.mp3", "/dynamic")
                .as_bytes(),
        )
        .await?;
    assert!(head(&mut encoder).await?.starts_with(b"HTTP/1.0 200"));
    let mut listener = TcpStream::connect(server.address).await?;
    listener
        .write_all(b"GET /dynamic HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    assert!(head(&mut listener).await?.starts_with(b"HTTP/1.0 200"));
    assert_eq!(
        management(&server, "POST", "/api/server/drain").await?.0,
        200
    );
    encoder.write_all(AUDIO).await?;
    let mut received = vec![0; AUDIO.len()];
    timeout(Duration::from_secs(2), listener.read_exact(&mut received)).await??;
    assert_eq!(received, AUDIO);
    let blocked = request(
        server.address,
        source_head("PUT", "HTTP/1.1", "Expect: 100-continue\r\n")
            .replace("/station.mp3", "/new-dynamic")
            .as_bytes(),
    )
    .await?;
    assert!(blocked.starts_with(b"HTTP/1.0 503"));
    assert!(!String::from_utf8(blocked)?.contains("100 Continue"));
    let blocked = request(
        server.address,
        b"GET /dynamic HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(blocked.starts_with(b"HTTP/1.1 503"));
    assert_eq!(
        management(&server, "DELETE", "/api/sources/dynamic")
            .await?
            .0,
        204
    );
    let mut end = Vec::new();
    timeout(Duration::from_secs(2), listener.read_to_end(&mut end)).await??;
    until(|| {
        metric(&server.metrics, "active_sources") == 0
            && metric(&server.metrics, "active_listeners") == 0
    })
    .await?;
    assert_eq!(
        management(&server, "GET", "/api/mounts/dynamic").await?.0,
        404
    );
    server.stop().await
}

// Synthetic independent frames make the exact splice points deterministic.
fn migration_frames(mime: &str, payload: u8) -> (Vec<u8>, usize) {
    let length = if mime == "audio/mpeg" { 417 } else { 10 };
    let mut bytes = vec![payload; length * 3];
    for offset in [0, length, length * 2] {
        if mime == "audio/mpeg" {
            bytes[offset..offset + 6].copy_from_slice(&[0xff, 0xfb, 0x90, 0, 0, 0]);
        } else {
            bytes[offset..offset + 7].copy_from_slice(&[0xff, 0xf1, 0x4c, 0x80, 1, 0x5f, 0xfc]);
        }
    }
    (bytes, length)
}
async fn migration_listener(server: &TestServer, path: &str) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.address).await?;
    socket
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
        .await?;
    assert!(head(&mut socket).await?.starts_with(b"HTTP/1.0 200"));
    Ok(socket)
}
async fn migration_read(socket: &mut TcpStream, expected: &[u8]) -> TestResult {
    let mut bytes = vec![0; expected.len()];
    timeout(Duration::from_secs(2), socket.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, expected);
    Ok(())
}
#[tokio::test]
async fn live_fallback_and_failback_keep_http_socket_identity_and_admin_controls() -> TestResult {
    for mime in ["audio/mpeg", "audio/aac"] {
        let server = TestServer::start(fallback_settings()).await?;
        let mut primary = TcpStream::connect(server.address).await?;
        primary
            .write_all(
                source_head("PUT", "HTTP/1.1", "")
                    .replace("audio/mpeg", mime)
                    .as_bytes(),
            )
            .await?;
        assert!(head(&mut primary).await?.starts_with(b"HTTP/1.0 200"));
        let mut backup = fallback_encoder(&server, mime).await?;
        let mut client = migration_listener(&server, "/station.mp3").await?;
        let mut direct = migration_listener(&server, "/other.mp3").await?;
        let (original, length) = migration_frames(mime, 0x11);
        let (fallback, _) = migration_frames(mime, 0x22);
        primary.write_all(&original).await?;
        migration_read(&mut client, &original).await?;
        backup.write_all(&fallback).await?;
        migration_read(&mut direct, &fallback).await?;
        let before = management(&server, "GET", "/api/listeners?mount=%2Fstation.mp3")
            .await?
            .1;
        let id = before["items"][0]["id"]
            .as_str()
            .ok_or("listener id")?
            .to_owned();
        // The administrative response synchronizes source cancellation with the test.
        assert_eq!(
            management(&server, "DELETE", "/api/sources/station.mp3")
                .await?
                .0,
            204
        );
        migration_read(&mut client, &fallback[length * 2..]).await?;
        let moved = management(&server, "GET", "/api/listeners?mount=%2Fother.mp3")
            .await?
            .1;
        assert_eq!(moved["items"].as_array().ok_or("items")?.len(), 2);
        assert!(
            moved["items"]
                .as_array()
                .ok_or("items")?
                .iter()
                .any(|item| item["id"] == id && item["requested_mount"] == "/station.mp3")
        );
        assert_eq!(metric(&server.metrics, "active_listeners"), 2);
        assert_eq!(metric(&server.metrics, "listeners_connected_total"), 2);
        drop(primary);
        observe_metric(&server.metrics, "active_sources", 1).await?;
        let mut recovered = TcpStream::connect(server.address).await?;
        recovered
            .write_all(
                source_head("PUT", "HTTP/1.1", "")
                    .replace("audio/mpeg", mime)
                    .as_bytes(),
            )
            .await?;
        assert!(head(&mut recovered).await?.starts_with(b"HTTP/1.0 200"));
        let (returned, _) = migration_frames(mime, 0x33);
        recovered.write_all(&returned).await?;
        migration_read(&mut client, &returned[length * 2..]).await?;
        let after = management(&server, "GET", "/api/listeners?mount=%2Fstation.mp3")
            .await?
            .1;
        assert_eq!(after["items"][0]["id"], id);
        assert_eq!(
            after["items"][0]["connected_at"],
            before["items"][0]["connected_at"]
        );
        assert_eq!(
            management(&server, "GET", "/api/mounts/other.mp3").await?.1["active_listeners"],
            1
        );
        let mut fresh = migration_listener(&server, "/station.mp3").await?;
        recovered.write_all(&returned).await?;
        migration_read(&mut fresh, &returned).await?;
        migration_read(&mut client, &returned).await?;
        backup.write_all(&fallback).await?;
        migration_read(&mut direct, &fallback).await?;
        assert_eq!(
            management(&server, "DELETE", &format!("/api/listeners/{id}"))
                .await?
                .0,
            204
        );
        let mut end = Vec::new();
        timeout(Duration::from_secs(2), client.read_to_end(&mut end)).await??;
        assert!(end.is_empty());
        // Shutdown owns and cleans the remaining migrated/direct sessions and sources.
        server.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn playlists_point_at_the_mount_and_inherit_its_signed_auth() -> TestResult {
    let key = signed::KeyFile::new()?;
    let mut c = config();
    c.mounts[1].listener_auth = key.config();
    let server = TestServer::start(c).await?;
    let get = |path: &str| {
        format!("GET {path} HTTP/1.0\r\nHost: radio.example:8000\r\n\r\n").into_bytes()
    };
    let m3u = request(server.address, &get("/station.mp3.m3u")).await?;
    assert!(m3u.starts_with(b"HTTP/1.0 200"));
    assert!(String::from_utf8_lossy(&m3u).contains("content-type: audio/x-mpegurl"));
    assert!(response_body(&m3u)?.ends_with(b"http://radio.example:8000/station.mp3\n"));
    let pls = request(server.address, &get("/station.mp3.pls")).await?;
    assert!(
        String::from_utf8_lossy(response_body(&pls)?)
            .contains("File1=http://radio.example:8000/station.mp3\n")
    );
    let xspf = request(server.address, &get("/station.mp3.xspf")).await?;
    assert!(String::from_utf8_lossy(&xspf).contains("content-type: application/xspf+xml"));
    let head = request(
        server.address,
        b"HEAD /station.mp3.m3u HTTP/1.0\r\nHost: a\r\n\r\n",
    )
    .await?;
    assert!(head.starts_with(b"HTTP/1.0 200") && response_body(&head)?.is_empty());
    for path in ["/missing.mp3.m3u", "/.m3u"] {
        assert!(
            request(server.address, &get(path))
                .await?
                .starts_with(b"HTTP/1.0 404")
        );
    }
    let no_host = request(server.address, b"GET /station.mp3.m3u HTTP/1.0\r\n\r\n").await?;
    assert!(no_host.starts_with(b"HTTP/1.0 400"));

    let expires = signed::now()? + 50;
    let q = signed::query(signed::KEY, "/other.mp3", expires)?;
    let denied = request(server.address, &get("/other.mp3.m3u")).await?;
    assert!(denied.starts_with(b"HTTP/1.0 403"));
    let wrong = signed::query(signed::KEY, "/station.mp3", expires)?;
    let denied = request(server.address, &get(&format!("/other.mp3.m3u?{wrong}"))).await?;
    assert!(denied.starts_with(b"HTTP/1.0 403"));
    let signed_m3u = request(server.address, &get(&format!("/other.mp3.m3u?{q}&junk=1"))).await?;
    assert!(signed_m3u.starts_with(b"HTTP/1.0 200"));
    assert!(
        String::from_utf8_lossy(response_body(&signed_m3u)?)
            .ends_with(&format!("http://radio.example:8000/other.mp3?{q}\n"))
    );
    Ok(())
}

#[tokio::test]
async fn playlists_use_the_scheme_a_trusted_proxy_reports() -> TestResult {
    for (trusted, scheme) in [(true, "https"), (false, "http")] {
        let mut settings = config();
        if trusted {
            proxied(&mut settings);
        }
        let server = TestServer::start(settings).await?;
        let reply = request(
            server.address,
            b"GET /station.mp3.m3u HTTP/1.0\r\nHost: radio.example\r\nX-Forwarded-Proto: https\r\n\r\n",
        )
        .await?;
        assert_eq!(
            std::str::from_utf8(response_body(&reply)?)?,
            format!("{scheme}://radio.example/station.mp3\n"),
            "trusted proxy: {trusted}"
        );
        server.stop().await?;
    }
    Ok(())
}

fn temp_file(name: &str, bytes: &[u8]) -> TestResult<std::path::PathBuf> {
    let mut id = [0u8; 8];
    getrandom::fill(&mut id)?;
    let path = std::env::temp_dir().join(format!("quikcast-{name}-{}", u64::from_le_bytes(id)));
    std::fs::write(&path, bytes)?;
    Ok(path)
}

#[tokio::test]
async fn charset_decodes_legacy_metadata_updates_per_mount_and_per_request() -> TestResult {
    let mut settings = config();
    settings.mounts[0].charset = Some("ISO-8859-1".into());
    let server = TestServer::start(settings).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut reader = icy_listener(&server, "1").await?;
    let mut plain = icy_listener(&server, "0").await?;
    assert_eq!(
        read_icy_interval(&mut encoder, &mut reader, &mut plain, 0).await?,
        b"StreamTitle='';\0"
    );
    // The mount default (Latin-1) applies when the request names no charset.
    let response = update_title(&server, "song=Beyonc%E9", SECRET).await?;
    assert!(response.starts_with(b"HTTP/1.1 200"));
    let metadata = read_icy_interval(&mut encoder, &mut reader, &mut plain, 1).await?;
    assert_eq!(
        metadata.split(|b| *b == 0).next(),
        Some("StreamTitle='Beyoncé';".as_bytes())
    );
    // An explicit charset on the request wins over the mount default.
    let response = update_title(&server, "song=Zo%C3%AB&charset=UTF-8", SECRET).await?;
    assert!(response.starts_with(b"HTTP/1.1 200"));
    let metadata = read_icy_interval(&mut encoder, &mut reader, &mut plain, 2).await?;
    assert_eq!(
        metadata.split(|b| *b == 0).next(),
        Some("StreamTitle='Zoë';".as_bytes())
    );
    let bad = update_title(&server, "song=x&charset=no-such-charset", SECRET).await?;
    assert!(bad.starts_with(b"HTTP/1.1 400"));
    drop((reader, plain, encoder));
    server.stop().await
}

#[tokio::test]
async fn intro_plays_before_live_audio_and_duration_limit_disconnects() -> TestResult {
    let mut intro = vec![0xff, 0xfb, 0x90, 0x00];
    intro.extend((0..40_000).map(|i| (i % 251) as u8));
    let path = temp_file("intro", &intro)?;
    let mut settings = config();
    settings.mounts[0].intro = Some(path.clone());
    settings.mounts[0].max_listener_duration = 2;
    // The idle encoder must outlast the listener's limit.
    settings.limits.source_timeout_ms = 10_000;
    let server = TestServer::start(settings).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut listener = listener(&server).await?;
    // The first live frame decides whether the clip fits the stream.
    encoder.write_all(&AUDIO[..4096]).await?;
    // The whole clip arrives first, byte for byte, then the live stream follows.
    let mut received = vec![0; intro.len()];
    timeout(Duration::from_secs(2), listener.read_exact(&mut received)).await??;
    assert_eq!(received, intro);
    encoder.write_all(&AUDIO[4096..16384]).await?;
    // The live stream joins at the next frame boundary, so find where it picked up.
    let mut live = vec![0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut live)).await??;
    let at = AUDIO[4096..]
        .windows(16)
        .position(|w| w == &live[..16])
        .ok_or("live audio is not from the source")?
        + 4096;
    assert_eq!(live, &AUDIO[at..at + 4096]);
    // The limit ends this listener's connection while the source stays up.
    let started = std::time::Instant::now();
    let mut rest = Vec::new();
    timeout(Duration::from_secs(4), listener.read_to_end(&mut rest)).await??;
    assert!(started.elapsed() < Duration::from_millis(2500));
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    until(|| metric(&server.metrics, "active_listeners") == 0).await?;
    drop(encoder);
    std::fs::remove_file(path)?;
    server.stop().await
}

#[tokio::test]
async fn intro_with_a_different_sample_rate_is_skipped() -> TestResult {
    // 48 kHz mono clip against the 44.1 kHz stereo fixture stream.
    let mut intro = vec![0xff, 0xfb, 0x94, 0xc0];
    intro.extend(std::iter::repeat_n(0x55, 2000));
    let path = temp_file("intro-mismatch", &intro)?;
    let mut settings = config();
    settings.mounts[0].intro = Some(path.clone());
    let server = TestServer::start(settings).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut listener = listener(&server).await?;
    encoder.write_all(&AUDIO[..4096]).await?;
    // Live audio starts immediately; none of the clip is sent.
    let mut live = vec![0; 4096];
    timeout(Duration::from_secs(2), listener.read_exact(&mut live)).await??;
    assert_eq!(live, &AUDIO[..4096]);
    drop((listener, encoder));
    std::fs::remove_file(path)?;
    server.stop().await
}

fn remote_management(allowed_ips: &[&str]) -> quikcast::config::ManagementConfig {
    quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        allow_remote: true,
        allowed_ips: allowed_ips.iter().map(|ip| (*ip).into()).collect(),
        ..Default::default()
    }
}
async fn status_of(server: &TestServer, authorization: &str, path: &str) -> TestResult<u16> {
    let response = request(
        server.admin,
        format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{authorization}\r\n").as_bytes(),
    )
    .await?;
    let head = std::str::from_utf8(&response)?;
    Ok(head.split_whitespace().nth(1).ok_or("status")?.parse()?)
}
#[tokio::test]
async fn remote_management_serves_authenticated_clients_and_throttles_failures() -> TestResult {
    let mut settings = config();
    settings.management = Some(remote_management(&["127.0.0.0/8"]));
    let server = TestServer::start(settings).await?;
    let good = format!("Authorization: Bearer {MANAGEMENT_TOKEN}\r\n");
    for path in [
        "/api/stats",
        "/api/mounts",
        "/api/listeners?mount=%2Fstation.mp3&limit=10",
    ] {
        assert_eq!(status_of(&server, &good, path).await?, 200, "{path}");
    }
    assert_eq!(status_of(&server, "", "/api/stats").await?, 401);
    let wrong = "Authorization: Bearer wrong-wrong-wrong-wrong-wrong-wrong-wrong\r\n";
    for _ in 0..8 {
        assert_eq!(status_of(&server, wrong, "/api/stats").await?, 401);
    }
    // Ten failures from this client (including the anonymous one) lock it out, even with the right token.
    assert_eq!(status_of(&server, wrong, "/api/stats").await?, 401);
    assert_eq!(status_of(&server, &good, "/api/stats").await?, 429);
    server.stop().await
}
#[tokio::test]
async fn remote_management_allow_list_drops_other_peers() -> TestResult {
    let mut settings = config();
    settings.management = Some(remote_management(&["192.0.2.0/24"]));
    let server = TestServer::start(settings).await?;
    let good = format!("Authorization: Bearer {MANAGEMENT_TOKEN}\r\n");
    assert!(status_of(&server, &good, "/api/stats").await.is_err());
    server.stop().await
}
const WRONG_TOKEN: &str = "Authorization: Bearer wrong-wrong-wrong-wrong-wrong-wrong-wrong\r\n";
/// Remote management behind a loopback proxy, so `X-Forwarded-For` picks the client.
fn throttle_exempting(entries: &[&str]) -> Config {
    let mut settings = config();
    proxied(&mut settings);
    let mut management = remote_management(&[]);
    management.throttle_exempt_ips = entries.iter().map(|ip| (*ip).into()).collect();
    settings.management = Some(management);
    settings
}
/// Fails authentication past the limit, then reports the status for the correct token.
async fn after_failures(server: &TestServer, headers: &str) -> TestResult<u16> {
    for attempt in 0..12 {
        let status = status_of(server, &format!("{headers}{WRONG_TOKEN}"), "/api/stats").await?;
        assert!(
            status == 401 || (attempt >= 10 && status == 429),
            "{headers:?} attempt {attempt}: {status}"
        );
    }
    let good = format!("{headers}Authorization: Bearer {MANAGEMENT_TOKEN}\r\n");
    status_of(server, &good, "/api/stats").await
}
fn forwarded(ip: &str) -> String {
    format!("{FORWARDED}: {ip}\r\n")
}
#[tokio::test]
async fn throttle_exempt_client_is_never_limited_but_must_authenticate() -> TestResult {
    let server = TestServer::start(throttle_exempting(&["203.0.113.10"])).await?;
    let listed = forwarded("203.0.113.10");
    for _ in 0..25 {
        let wrong = format!("{listed}{WRONG_TOKEN}");
        assert_eq!(status_of(&server, &wrong, "/api/stats").await?, 401);
        assert_eq!(status_of(&server, &listed, "/api/stats").await?, 401);
    }
    assert_eq!(after_failures(&server, &listed).await?, 200);
    // Everyone else keeps the ten-failure budget.
    let other = forwarded("203.0.113.11");
    for _ in 0..10 {
        let wrong = format!("{other}{WRONG_TOKEN}");
        assert_eq!(status_of(&server, &wrong, "/api/stats").await?, 401);
    }
    let good = format!("{other}Authorization: Bearer {MANAGEMENT_TOKEN}\r\n");
    assert_eq!(status_of(&server, &good, "/api/stats").await?, 429);
    server.stop().await
}
#[tokio::test]
async fn throttle_exemption_matches_cidr_ipv6_and_mapped_addresses() -> TestResult {
    let server = TestServer::start(throttle_exempting(&[
        "198.51.100.0/24",
        "2001:db8:1::/48",
        "2001:db8:2::5",
        "::ffff:192.0.2.7",
    ]))
    .await?;
    for (ip, expected) in [
        ("198.51.100.200", 200),
        ("::ffff:198.51.100.9", 200),
        ("198.51.101.1", 429),
        ("2001:db8:1:ffff::1", 200),
        ("2001:db8:3::1", 429),
        // Failures share a /64, but the exemption covers only the listed address.
        ("2001:db8:2::6", 429),
        ("2001:db8:2::5", 200),
        ("192.0.2.7", 200),
        ("::ffff:192.0.2.7", 200),
        ("::ffff:192.0.2.8", 429),
    ] {
        assert_eq!(
            after_failures(&server, &forwarded(ip)).await?,
            expected,
            "{ip}"
        );
    }
    server.stop().await
}
#[tokio::test]
async fn forwarded_headers_cannot_claim_a_throttle_exemption() -> TestResult {
    let claim = format!(
        "{}CF-Connecting-IP: 203.0.113.10\r\n",
        forwarded("203.0.113.10")
    );
    // Without a trusted proxy both headers are ignored.
    let mut settings = throttle_exempting(&["203.0.113.10"]);
    settings.trusted_proxies = Default::default();
    let server = TestServer::start(settings).await?;
    assert_eq!(after_failures(&server, &claim).await?, 429);
    server.stop().await?;
    // A proxy appends the real client after whatever the client sent.
    let server = TestServer::start(throttle_exempting(&["203.0.113.10"])).await?;
    let spoofed = forwarded("203.0.113.10, 198.51.100.66");
    assert_eq!(after_failures(&server, &spoofed).await?, 429);
    server.stop().await?;
    // An unusable nearest entry resolves to the proxy's own address. Listing that
    // address must not exempt such requests.
    for headers in [
        forwarded("198.51.100.66, garbage"),
        forwarded("198.51.100.66:4000"),
        forwarded("198.51.100.66") + &forwarded(""),
    ] {
        let server = TestServer::start(throttle_exempting(&["127.0.0.0/8"])).await?;
        assert_eq!(after_failures(&server, &headers).await?, 429, "{headers}");
        // The proxy host's own requests carry no header and stay exempt.
        assert_eq!(after_failures(&server, "").await?, 200);
        server.stop().await?;
    }
    Ok(())
}
#[tokio::test]
async fn throttle_exemption_does_not_bypass_the_admin_allow_list() -> TestResult {
    let mut settings = throttle_exempting(&["127.0.0.0/8"]);
    if let Some(management) = &mut settings.management {
        management.allowed_ips = vec!["192.0.2.0/24".into()];
    }
    let server = TestServer::start(settings).await?;
    let good = format!("Authorization: Bearer {MANAGEMENT_TOKEN}\r\n");
    assert!(status_of(&server, &good, "/api/stats").await.is_err());
    server.stop().await
}
#[tokio::test]
async fn icecast_admin_honours_the_throttle_exemption() -> TestResult {
    let mut settings = throttle_exempting(&["203.0.113.10"]);
    settings.icecast_admin = Some(quikcast::config::IcecastAdminConfig {
        password: Some("icecast-admin-password".into()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    for (ip, expected) in [("203.0.113.10", "200"), ("203.0.113.11", "429")] {
        for _ in 0..10 {
            let wrong = format!(
                "{}Authorization: Basic {}\r\n",
                forwarded(ip),
                auth("wrong-machine-secret")
            );
            let reply = access_request(&server, "GET", "/admin/stats", &wrong).await?;
            assert!(reply.starts_with(b"HTTP/1.1 401"), "{ip}");
        }
        for (headers, status) in [
            // Past the limit a wrong password is still only unauthenticated for the exempt client.
            (forwarded(ip), if expected == "200" { "401" } else { "429" }),
            (
                format!("{}Authorization: Basic {}\r\n", forwarded(ip), admin_auth()),
                expected,
            ),
        ] {
            let reply = access_request(&server, "GET", "/admin/stats", &headers).await?;
            assert!(
                reply.starts_with(format!("HTTP/1.1 {status}").as_bytes()),
                "{ip}: {}",
                String::from_utf8_lossy(&reply)
            );
        }
    }
    server.stop().await
}
#[tokio::test]
async fn loopback_management_is_not_throttled_without_allow_remote() -> TestResult {
    let mut settings = config();
    settings.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let good = format!("Authorization: Bearer {MANAGEMENT_TOKEN}\r\n");
    for _ in 0..12 {
        assert_eq!(status_of(&server, "", "/api/stats").await?, 401);
    }
    assert_eq!(status_of(&server, &good, "/api/stats").await?, 200);
    server.stop().await
}

const FORWARDED: &str = "X-Forwarded-For";
fn proxied(settings: &mut Config) {
    settings.trusted_proxies.ips = vec!["127.0.0.0/8".into()];
}
async fn from_ip(server: &TestServer, ip: &str) -> TestResult<Vec<u8>> {
    access_request(
        server,
        "GET",
        "/station.mp3",
        &format!("{FORWARDED}: {ip}\r\n"),
    )
    .await
}
#[tokio::test]
async fn one_address_cannot_hold_more_than_its_listener_cap() -> TestResult {
    let mut settings = drain_settings();
    proxied(&mut settings);
    settings.mounts[0].access = Some(access_policy("listeners_per_ip=2")?);
    settings.access = Some(global_access("listeners_per_ip=3")?);
    let server = TestServer::start(settings).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let header = |ip: &str| format!("{FORWARDED}: {ip}\r\n");
    let first = access_listener(&server, "/station.mp3", &header("203.0.113.10")).await?;
    let second = access_listener(&server, "/station.mp3", &header("203.0.113.10")).await?;
    // The mount allows two per address; the third is refused with 429 and counted.
    assert!(
        from_ip(&server, "203.0.113.10")
            .await?
            .starts_with(b"HTTP/1.1 429")
    );
    assert_eq!(metric(&server.metrics, "listener_per_ip_rejected_total"), 1);
    // Other addresses are unaffected, and so is the same host on another mount.
    let other = access_listener(&server, "/station.mp3", &header("203.0.113.11")).await?;
    // Closing a listener frees its slot.
    drop(first);
    until(|| metric(&server.metrics, "active_listeners") == 2).await?;
    encoder.write_all(&AUDIO[..1024]).await?;
    let again = access_listener(&server, "/station.mp3", &header("203.0.113.10")).await?;
    let info = management(&server, "GET", "/api/mounts/station.mp3")
        .await?
        .1;
    assert_eq!(info["access"]["listeners_per_ip"], 2);
    drop((second, other, again));
    server.stop().await
}
#[tokio::test]
async fn global_per_address_cap_spans_mounts() -> TestResult {
    let mut settings = drain_settings();
    proxied(&mut settings);
    settings.access = Some(global_access("listeners_per_ip=1")?);
    let server = TestServer::start(settings).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let header = format!("{FORWARDED}: 203.0.113.30\r\n");
    let _listener = access_listener(&server, "/station.mp3", &header).await?;
    assert!(
        from_ip(&server, "203.0.113.30")
            .await?
            .starts_with(b"HTTP/1.1 429")
    );
    // IPv6 addresses in one /64 share a budget.
    let _v6 = access_listener(
        &server,
        "/station.mp3",
        &format!("{FORWARDED}: 2001:db8:0:1::1\r\n"),
    )
    .await?;
    assert!(
        from_ip(&server, "2001:db8:0:1:ffff::9")
            .await?
            .starts_with(b"HTTP/1.1 429")
    );
    server.stop().await
}
#[tokio::test]
async fn runtime_ban_refuses_and_kicks_until_lifted() -> TestResult {
    let mut settings = drain_settings();
    proxied(&mut settings);
    let server = TestServer::start(settings).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut victim = access_listener(
        &server,
        "/station.mp3",
        &format!("{FORWARDED}: 203.0.113.50\r\n"),
    )
    .await?;
    let bystander = access_listener(
        &server,
        "/station.mp3",
        &format!("{FORWARDED}: 203.0.113.51\r\n"),
    )
    .await?;
    for (query, code) in [
        ("", 400),
        ("?ip=nonsense", 400),
        ("?ip=203.0.113.50&ttl_seconds=0", 400),
        ("?ip=203.0.113.50&ttl_seconds=99999999", 400),
        ("?ip=203.0.113.50&kick=maybe", 400),
        ("?ip=203.0.113.50&surprise=1", 400),
    ] {
        assert_eq!(
            management(&server, "POST", &format!("/api/bans{query}"))
                .await?
                .0,
            code,
            "{query}"
        );
    }
    let (status, created) = management(
        &server,
        "POST",
        "/api/bans?ip=203.0.113.50&ttl_seconds=600&reason=abuse&kick=true",
    )
    .await?;
    assert_eq!(status, 201);
    assert_eq!(created["kicked_listeners"], 1);
    // The banned listener is disconnected; the neighbour stays.
    let mut rest = Vec::new();
    timeout(Duration::from_secs(2), victim.read_to_end(&mut rest)).await??;
    assert!(
        from_ip(&server, "203.0.113.50")
            .await?
            .starts_with(b"HTTP/1.1 403")
    );
    assert_eq!(metric(&server.metrics, "listener_banned_total"), 1);
    let (_, list) = management(&server, "GET", "/api/bans").await?;
    assert_eq!(list["items"][0]["ip"], "203.0.113.50");
    assert_eq!(list["items"][0]["reason"], "abuse");
    // A whole range can be banned too, and HEAD is refused as well.
    assert_eq!(
        management(&server, "POST", "/api/bans?ip=198.51.100.0%2F24")
            .await?
            .0,
        201
    );
    assert!(
        access_request(
            &server,
            "HEAD",
            "/station.mp3",
            &format!("{FORWARDED}: 198.51.100.77\r\n")
        )
        .await?
        .starts_with(b"HTTP/1.1 403")
    );
    assert_eq!(
        management(&server, "DELETE", "/api/bans?ip=203.0.113.50")
            .await?
            .0,
        204
    );
    assert_eq!(
        management(&server, "DELETE", "/api/bans?ip=203.0.113.50")
            .await?
            .0,
        404
    );
    let back = access_listener(
        &server,
        "/station.mp3",
        &format!("{FORWARDED}: 203.0.113.50\r\n"),
    )
    .await?;
    drop((back, bystander));
    server.stop().await
}
#[tokio::test]
async fn revoked_signed_link_stops_working_but_others_keep_working() -> TestResult {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let key = b"0123456789abcdef0123456789abcdef";
    let mut id = [0; 8];
    getrandom::fill(&mut id)?;
    let key_file = std::env::temp_dir().join(format!("quikcast-revoke-{}", u64::from_le_bytes(id)));
    std::fs::write(&key_file, key)?;
    let mut settings = drain_settings();
    settings.mounts[0].listener_auth = quikcast::config::ListenerAuthConfig::SignedUrl {
        secret_file: key_file.clone(),
        max_ttl_seconds: 3600,
        clock_skew_seconds: 0,
        previous_secret_files: Vec::new(),
        bind_ip: false,
    };
    let server = TestServer::start(settings).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let sign = |expires: u64| -> TestResult<String> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key)?;
        mac.update(format!("/station.mp3\n{expires}").as_bytes());
        Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
    };
    let (leaked, kept) = (now + 600, now + 601);
    let (leaked_sig, kept_sig) = (sign(leaked)?, sign(kept)?);
    let url = |expires: u64, sig: &str| format!("/station.mp3?expires={expires}&sig={sig}");
    let works = |expires: u64, sig: String| {
        let server = &server;
        async move {
            let response = access_request(server, "HEAD", &url(expires, &sig), "").await?;
            TestResult::Ok(String::from_utf8_lossy(&response).contains("200 OK"))
        }
    };
    assert!(works(leaked, leaked_sig.clone()).await?);
    assert!(works(kept, kept_sig.clone()).await?);
    for (query, code) in [
        ("", 400),
        (&format!("?sig={leaked_sig}"), 400),
        (&format!("?sig=short&expires={leaked}"), 400),
        (&format!("?sig={leaked_sig}&expires={}", now - 1000), 400),
        (
            &format!("?sig={leaked_sig}&expires={}", now + 10_000_000),
            400,
        ),
    ] {
        assert_eq!(
            management(&server, "POST", &format!("/api/revocations{query}"))
                .await?
                .0,
            code,
            "{query}"
        );
    }
    assert_eq!(
        management(
            &server,
            "POST",
            &format!("/api/revocations?sig={leaked_sig}&expires={leaked}")
        )
        .await?
        .0,
        201
    );
    assert!(!works(leaked, leaked_sig.clone()).await?);
    assert_eq!(metric(&server.metrics, "listener_link_revoked_total"), 1);
    assert!(works(kept, kept_sig).await?);
    let (_, list) = management(&server, "GET", "/api/revocations").await?;
    assert_eq!(list["items"][0]["signature"], leaked_sig.as_str());
    assert_eq!(
        management(
            &server,
            "DELETE",
            &format!("/api/revocations?sig={leaked_sig}")
        )
        .await?
        .0,
        204
    );
    assert!(works(leaked, leaked_sig).await?);
    std::fs::remove_file(key_file)?;
    server.stop().await
}

fn admin_auth() -> String {
    STANDARD.encode("admin:icecast-admin-password")
}
async fn icecast_get(
    server: &TestServer,
    path_and_query: &str,
    auth: Option<String>,
) -> TestResult<String> {
    let header = auth.map_or(String::new(), |a| format!("Authorization: Basic {a}\r\n"));
    let raw = request(
        server.address,
        format!("GET {path_and_query} HTTP/1.1\r\nHost: radio.test:8000\r\n{header}\r\n")
            .as_bytes(),
    )
    .await?;
    Ok(String::from_utf8(raw)?)
}

#[tokio::test]
async fn icecast_admin_api_serves_stats_listclients_and_killclient() -> TestResult {
    let mut cfg = config();
    cfg.icecast_admin = Some(quikcast::config::IcecastAdminConfig {
        password: Some("icecast-admin-password".into()),
        ..Default::default()
    });
    let server = TestServer::start(cfg).await?;
    let encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let _one = listener(&server).await?;
    let _two = listener(&server).await?;

    // Authentication: anonymous and wrong credentials are refused; the source secret is not an admin secret.
    let anonymous = icecast_get(&server, "/admin/stats", None).await?;
    assert!(anonymous.starts_with("HTTP/1.1 401"), "{anonymous}");
    assert!(anonymous.to_lowercase().contains("www-authenticate: basic"));
    let source_secret = icecast_get(&server, "/admin/stats", Some(auth(SECRET))).await?;
    assert!(source_secret.starts_with("HTTP/1.1 401"));

    let stats = icecast_get(&server, "/admin/stats", Some(admin_auth())).await?;
    assert!(stats.starts_with("HTTP/1.1 200"), "{stats}");
    assert!(stats.contains("<source mount=\"/station.mp3\">"), "{stats}");
    assert!(stats.contains("<listeners>2</listeners>"));
    assert!(stats.contains("<server_name>Test Station</server_name>"));
    assert!(stats.contains("<listenurl>http://radio.test:8000/station.mp3</listenurl>"));
    assert!(
        !stats.contains("/other.mp3"),
        "mounts without a source are not listed"
    );
    let stats_xml = icecast_get(&server, "/admin/stats.xml", Some(admin_auth())).await?;
    assert!(stats_xml.contains("<listeners>2</listeners>"));
    let mounts = icecast_get(&server, "/admin/listmounts", Some(admin_auth())).await?;
    assert!(mounts.contains("<source mount=\"/station.mp3\"><listeners>2</listeners></source>"));

    let clients = icecast_get(
        &server,
        "/admin/listclients?mount=/station.mp3",
        Some(admin_auth()),
    )
    .await?;
    assert!(clients.contains("<Listeners>2</Listeners>"), "{clients}");
    assert!(clients.contains("<IP>127.0.0.1</IP>"));
    assert_eq!(clients.matches("<listener>").count(), 2);
    let id = clients
        .split("<ID>")
        .nth(1)
        .and_then(|s| s.split("</ID>").next())
        .ok_or("no listener id")?
        .to_owned();
    assert!(id.parse::<u64>()? > 0);
    let missing = icecast_get(
        &server,
        "/admin/listclients?mount=/nope.mp3",
        Some(admin_auth()),
    )
    .await?;
    assert!(missing.starts_with("HTTP/1.1 400") && missing.contains("<return>0</return>"));
    let no_mount = icecast_get(&server, "/admin/listclients", Some(admin_auth())).await?;
    assert!(no_mount.starts_with("HTTP/1.1 400"));

    let killed = icecast_get(
        &server,
        &format!("/admin/killclient?mount=/station.mp3&id={id}"),
        Some(admin_auth()),
    )
    .await?;
    assert!(killed.contains("<return>1</return>"), "{killed}");
    until_listeners(&server, 1).await?;
    let again = icecast_get(
        &server,
        &format!("/admin/killclient?mount=/station.mp3&id={id}"),
        Some(admin_auth()),
    )
    .await?;
    assert!(again.contains("<return>0</return>"));

    // Artist/title are split, and the public JSON status works without credentials.
    let np = icecast_get(
        &server,
        "/admin/metadata?mount=%2Fstation.mp3&mode=updinfo&song=Daft+Punk+-+One+More+Time",
        Some(admin_auth()),
    )
    .await?;
    assert!(np.contains("<return>1</return>"));
    let stats = icecast_get(&server, "/admin/stats", Some(admin_auth())).await?;
    assert!(
        stats.contains("<artist>Daft Punk</artist><title>One More Time</title>"),
        "{stats}"
    );
    let json = icecast_get(&server, "/status-json.xsl?mount=/station.mp3", None).await?;
    assert!(
        json.starts_with("HTTP/1.1 200") && json.contains("application/json"),
        "{json}"
    );
    let body: serde_json::Value =
        serde_json::from_str(json.split("\r\n\r\n").nth(1).ok_or("no body")?)?;
    let source = &body["icestats"]["source"];
    assert_eq!(source["listeners"], 1);
    assert_eq!(source["listenurl"], "http://radio.test:8000/station.mp3");
    assert_eq!(source["server_type"], "audio/mpeg");
    assert_eq!(source["artist"], "Daft Punk");
    assert_eq!(source["title"], "One More Time");
    let none = icecast_get(&server, "/status-json.xsl?mount=/other.mp3", None).await?;
    assert!(!none.contains("\"source\""), "{none}");

    // The admin credential may also push titles, like Icecast's admin user.
    let title = icecast_get(
        &server,
        "/admin/metadata?mount=%2Fstation.mp3&mode=updinfo&song=Hi",
        Some(admin_auth()),
    )
    .await?;
    assert!(title.contains("<return>1</return>"), "{title}");
    drop(encoder);
    server.stop().await
}

async fn until_listeners(server: &TestServer, expected: usize) -> TestResult {
    timeout(Duration::from_secs(3), async {
        loop {
            let clients = icecast_get(
                server,
                "/admin/listclients?mount=/station.mp3",
                Some(admin_auth()),
            )
            .await?;
            if clients.contains(&format!("<Listeners>{expected}</Listeners>")) {
                return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(());
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    Ok(())
}

const RULES: &str = r#"
let office = [127.0.0.0/8]
local:   allow  when ip in office
seen:    log    when ua.has("Player")
curl:    deny   when ua.starts("curl/")
scraper: ban 1h when ip == 198.51.100.7
source {
  studio_only: deny when ip !in office
}
test allow { ip: 203.0.113.1, ua: "Player/1", mount: "/station.mp3" }
test deny curl { ip: 203.0.113.1, ua: "curl/8", mount: "/station.mp3" }
"#;

#[tokio::test]
async fn rules_file_denies_bans_logs_and_guards_encoders() -> TestResult {
    let rules = temp_file("rules.qc", RULES.as_bytes())?;
    let mut settings = drain_settings();
    proxied(&mut settings);
    settings.access = Some(quikcast::config::AccessConfig {
        rules_file: Some(rules.clone()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    // Encoders from the office pass the source section; others are refused before the password.
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let refused = request(
        server.address,
        source_head("PUT", "HTTP/1.1", &format!("{FORWARDED}: 203.0.113.9\r\n")).as_bytes(),
    )
    .await?;
    assert!(
        refused.starts_with(b"HTTP/1.0 403"),
        "{}",
        String::from_utf8_lossy(&refused)
    );
    assert_eq!(metric(&server.metrics, "rules_source_denied_total"), 1);

    let curl = access_request(
        &server,
        "GET",
        "/station.mp3",
        &format!("{FORWARDED}: 203.0.113.50\r\nUser-Agent: curl/8.4\r\n"),
    )
    .await?;
    assert!(curl.starts_with(b"HTTP/1.1 403"));
    assert_eq!(metric(&server.metrics, "rules_listener_denied_total"), 1);
    let _player = access_listener(
        &server,
        "/station.mp3",
        &format!("{FORWARDED}: 203.0.113.51\r\nUser-Agent: Player/2\r\n"),
    )
    .await?;
    assert_eq!(metric(&server.metrics, "rules_logged_total"), 1);

    // A ban rule refuses and bans; the next request is refused by the runtime ban itself.
    assert!(
        from_ip(&server, "198.51.100.7")
            .await?
            .starts_with(b"HTTP/1.1 403")
    );
    assert_eq!(metric(&server.metrics, "rules_listener_banned_total"), 1);
    let (_, bans) = management(&server, "GET", "/api/bans").await?;
    assert_eq!(bans["items"][0]["ip"], "198.51.100.7");
    assert_eq!(bans["items"][0]["reason"], "rule scraper");
    assert!(
        from_ip(&server, "198.51.100.7")
            .await?
            .starts_with(b"HTTP/1.1 403")
    );
    assert_eq!(metric(&server.metrics, "listener_banned_total"), 1);

    let (status, info) = management(&server, "GET", "/api/rules").await?;
    assert_eq!(status, 200);
    assert_eq!(info["enabled"], true);
    let hits = |name: &str| {
        info["rules"]
            .as_array()
            .and_then(|rules| rules.iter().find(|r| r["name"] == name))
            .map(|r| r["hits"].clone())
    };
    assert_eq!(hits("curl"), Some(1.into()));
    assert_eq!(hits("scraper"), Some(1.into()));
    assert_eq!(hits("studio_only"), Some(1.into()));
    assert!(metric(&server.metrics, "rules_evaluations_total") >= 5);
    server.stop().await?;
    std::fs::remove_file(rules)?;
    Ok(())
}

#[tokio::test]
async fn rules_file_errors_and_failing_tests_stop_startup() -> TestResult {
    for (text, needle) in [
        (
            "x: deny when country == \"GH\"\n",
            ":1:22: country is compared with a string",
        ),
        (
            "x: deny when true\ntest allow { ip: 1.2.3.4, mount: \"/\" }\n",
            ":2: test failed",
        ),
    ] {
        let rules = temp_file("bad-rules.qc", text.as_bytes())?;
        let mut settings = config();
        settings.access = Some(quikcast::config::AccessConfig {
            rules_file: Some(rules.clone()),
            ..Default::default()
        });
        let message = Server::new(settings)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(message.contains(needle), "{message}");
        std::fs::remove_file(rules)?;
    }
    Ok(())
}

#[tokio::test]
async fn explain_reports_the_deciding_rule() -> TestResult {
    let rules = temp_file("explain.qc", RULES.as_bytes())?;
    let mut settings = config();
    settings.access = Some(quikcast::config::AccessConfig {
        rules_file: Some(rules.clone()),
        ..Default::default()
    });
    let server = Server::new(settings)?;
    let report = server.explain(&quikcast::server::ExplainQuery {
        ip: "203.0.113.5".parse()?,
        ua: "curl/8.4".into(),
        mount: "/station.mp3".into(),
        country: Some("GH".into()),
        asn: Some("unknown".into()),
        ..Default::default()
    })?;
    assert!(report.contains("country GH  asn unknown"), "{report}");
    assert!(report.ends_with("decision: deny by curl\n"), "{report}");
    std::fs::remove_file(rules)?;
    Ok(())
}

const LIVE_RULES: &str = r#"
hotlink:  deny   when referer != "" && !referer.starts("https://myradio.example")
swap:     send "/international.mp3" when ua.has("Mover")
hammer:   ban 1h when ip.rate(1m) > 3
hoarder:  deny   when ip.listeners >= 1
cap:      limit 1h when ua.has("Capped")
"#;

#[tokio::test]
async fn rules_file_sends_rates_counts_and_limits() -> TestResult {
    let rules = temp_file("live-rules.qc", LIVE_RULES.as_bytes())?;
    let mut settings = drain_settings();
    proxied(&mut settings);
    settings.access = Some(quikcast::config::AccessConfig {
        rules_file: Some(rules.clone()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let from = |ip: &str, extra: &str| format!("{FORWARDED}: {ip}\r\n{extra}");

    // Hotlinking from another site is refused; our own site is fine.
    let embedded = access_request(
        &server,
        "GET",
        "/station.mp3",
        &from("203.0.113.1", "Referer: https://elsewhere.example/\r\n"),
    )
    .await?;
    assert!(embedded.starts_with(b"HTTP/1.1 403"));

    // `send` redirects to the other mount.
    let moved = String::from_utf8(
        access_request(
            &server,
            "GET",
            "/station.mp3",
            &from("203.0.113.2", "User-Agent: Mover/1\r\n"),
        )
        .await?,
    )?;
    assert!(moved.starts_with("HTTP/1.1 302"), "{moved}");
    assert!(
        moved
            .to_lowercase()
            .contains("location: /international.mp3"),
        "{moved}"
    );
    assert_eq!(metric(&server.metrics, "rules_listener_sent_total"), 1);

    // One listener per address; a second from the same address is refused.
    let first = access_listener(
        &server,
        "/station.mp3",
        &from("203.0.113.3", "User-Agent: Capped/1\r\n"),
    )
    .await?;
    assert_eq!(metric(&server.metrics, "rules_listener_limited_total"), 1);
    let second = access_request(&server, "GET", "/station.mp3", &from("203.0.113.3", "")).await?;
    assert!(second.starts_with(b"HTTP/1.1 403"));
    drop(first);

    // A fourth connection within a minute is banned.
    for _ in 0..3 {
        let _ = access_request(&server, "HEAD", "/station.mp3", &from("203.0.113.4", "")).await?;
    }
    let fourth = access_request(&server, "HEAD", "/station.mp3", &from("203.0.113.4", "")).await?;
    assert!(fourth.starts_with(b"HTTP/1.1 403"));
    assert_eq!(metric(&server.metrics, "rules_listener_banned_total"), 1);
    let (_, bans) = management(&server, "GET", "/api/bans").await?;
    assert_eq!(bans["items"][0]["reason"], "rule hammer");
    server.stop().await?;
    std::fs::remove_file(rules)?;
    Ok(())
}

#[tokio::test]
async fn declared_bitrate_over_the_limit_is_refused_with_403() -> TestResult {
    let mut options = config();
    options.sources.max_bitrate_kbps = 64;
    // /station.mp3 declares 128 kbit/s: the global 64 refuses it, while /other.mp3 lifts its own.
    options.mounts[1].max_bitrate_kbps = Some(0);
    let server = TestServer::start(options).await?;
    let response = request(
        server.address,
        source_head("SOURCE", "HTTP/1.0", "").as_bytes(),
    )
    .await?;
    assert!(String::from_utf8_lossy(&response).contains(" 403 "));
    assert_eq!(metric(&server.metrics, "active_sources"), 0);
    let mut other = TcpStream::connect(server.address).await?;
    let text = source_head("SOURCE", "HTTP/1.0", "")
        .replace("/station.mp3", "/other.mp3")
        .replace(&auth(SECRET), &auth(&format!("{SECRET}-other")));
    other.write_all(text.as_bytes()).await?;
    assert!(head(&mut other).await?.starts_with(b"HTTP/1.0 200 OK"));
    server.stop().await
}

#[tokio::test]
async fn measured_bitrate_over_the_limit_disconnects_the_source() -> TestResult {
    let mut options = config();
    // The header says 128, which is within the limit; the bytes sent are not.
    options.mounts[0].max_bitrate_kbps = Some(128);
    let server = TestServer::start(options).await?;
    let mut socket = source(&server, "SOURCE", "HTTP/1.0").await?;
    // 128 kbit/s allows about 184 KB per 10 s window with headroom; 400 KB at once is far over.
    let flood: Vec<u8> = AUDIO.iter().copied().cycle().take(400_000).collect();
    let _ = socket.write_all(&flood).await;
    until(|| metric(&server.metrics, "active_sources") == 0).await?;
    assert_eq!(
        metric(
            &server.metrics,
            "source_disconnects_total{reason=\"bitrate_limit\"}"
        ),
        1
    );
    // A source within the limit is unaffected.
    let mut ok = source(&server, "SOURCE", "HTTP/1.0").await?;
    ok.write_all(AUDIO).await?;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    server.stop().await
}

async fn admin(server: &TestServer, path_and_query: &str) -> TestResult<String> {
    let header = format!("Authorization: Basic {}\r\n", basic_admin(SECRET));
    let raw = access_request(server, "GET", path_and_query, &header).await?;
    Ok(String::from_utf8(raw)?)
}
fn basic_admin(password: &str) -> String {
    STANDARD.encode(format!("admin:{password}"))
}

/// Feed `encoder` until `reader` receives a run of `marker`'s audio.
async fn hears(encoder: &mut TcpStream, reader: &mut TcpStream, marker: &[u8]) -> TestResult {
    let mut heard = Vec::new();
    let mut chunk = [0; 4096];
    timeout(Duration::from_secs(5), async {
        loop {
            encoder.write_all(marker).await?;
            if let Ok(read) = timeout(Duration::from_millis(50), reader.read(&mut chunk)).await {
                let read = read?;
                if read == 0 {
                    return Err("listener was disconnected".into());
                }
                heard.extend_from_slice(&chunk[..read]);
                if heard.windows(marker.len()).any(|w| w == marker) {
                    return TestResult::Ok(());
                }
            }
        }
    })
    .await?
}

/// One 128 kbps MP3 frame filled with `payload`.
fn mp3_frame(payload: u8) -> Vec<u8> {
    let mut frame = vec![payload; 417];
    frame[..6].copy_from_slice(&[0xff, 0xfb, 0x90, 0, 0, 0]);
    frame
}

#[tokio::test]
async fn icecast_admin_moves_listeners_and_kills_sources() -> TestResult {
    let mut settings = fallback_settings();
    settings.mounts[0].fallback = None;
    settings.icecast_admin = Some(quikcast::config::IcecastAdminConfig {
        password: Some(SECRET.into()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let mut main = source(&server, "PUT", "HTTP/1.1").await?;
    let mut other = fallback_encoder(&server, "audio/mpeg").await?;
    let mut reader = migration_listener(&server, "/station.mp3").await?;
    hears(&mut main, &mut reader, &mp3_frame(1)).await?;

    for (query, reason) in [
        ("mount=%2Fstation.mp3", "required"),
        (
            "mount=%2Fstation.mp3&destination=%2Fmissing",
            "does not exist",
        ),
        ("mount=%2Fstation.mp3&destination=%2Fstation.mp3", "same"),
    ] {
        let reply = admin(&server, &format!("/admin/moveclients?{query}")).await?;
        assert!(reply.contains(reason), "{reply}");
    }
    let reply = admin(
        &server,
        "/admin/moveclients?mount=%2Fstation.mp3&destination=%2Fother.mp3",
    )
    .await?;
    assert!(reply.contains("<return>1</return>"), "{reply}");
    // The move completes once the destination has audio to join.
    hears(&mut other, &mut reader, &mp3_frame(2)).await?;
    let records = management(&server, "GET", "/api/listeners?mount=%2Fother.mp3")
        .await?
        .1;
    assert_eq!(records["items"][0]["requested_mount"], "/station.mp3");
    assert_eq!(records["items"][0]["serving_mount"], "/other.mp3");
    // It stays moved although the original stream is still live.
    main.write_all(&mp3_frame(1).repeat(4)).await?;
    hears(&mut other, &mut reader, &mp3_frame(3)).await?;

    let reply = admin(&server, "/admin/killsource?mount=%2Fother.mp3").await?;
    assert!(reply.contains("Source Removed"), "{reply}");
    let mut rest = Vec::new();
    timeout(Duration::from_secs(2), reader.read_to_end(&mut rest)).await??;
    let reply = admin(&server, "/admin/killsource?mount=%2Fother.mp3").await?;
    assert!(reply.contains("no source"), "{reply}");
    drop((main, other, reader));
    server.stop().await
}

#[tokio::test]
async fn icecast_admin_reports_listeners_that_cannot_be_moved() -> TestResult {
    let mut settings = fallback_settings();
    settings.mounts[0].fallback = None;
    settings.icecast_admin = Some(quikcast::config::IcecastAdminConfig {
        password: Some(SECRET.into()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let mut main = source(&server, "PUT", "HTTP/1.1").await?;
    let mut other = fallback_encoder(&server, "audio/mpeg").await?;
    let mut stuck = migration_listener(&server, "/station.mp3").await?;
    hears(&mut main, &mut stuck, &mp3_frame(1)).await?;
    // The channel mode changes mid-stream, after which no boundary can be trusted.
    let mut stereo = mp3_frame(2);
    stereo[3] = 0xc0;
    hears(&mut main, &mut stuck, &stereo).await?;

    let order = "/admin/moveclients?mount=%2Fstation.mp3&destination=%2Fother.mp3";
    let reply = admin(&server, order).await?;
    assert!(reply.contains("None of the listeners"), "{reply}");
    assert!(reply.contains("<return>0</return>"), "{reply}");
    // One that joined later can move, and the reply says how many cannot.
    let mut reader = migration_listener(&server, "/station.mp3").await?;
    hears(&mut main, &mut reader, &stereo).await?;
    let reply = admin(&server, order).await?;
    assert!(reply.contains("<return>1</return>"), "{reply}");
    assert!(reply.contains("(1 must reconnect"), "{reply}");
    hears(&mut other, &mut reader, &mp3_frame(3)).await?;
    hears(&mut main, &mut stuck, &stereo).await?;
    drop((main, other, stuck, reader));
    server.stop().await
}

#[tokio::test]
async fn failed_source_logins_are_limited_per_mount_and_for_title_updates() -> TestResult {
    let mut settings = config();
    settings.icecast_admin = Some(quikcast::config::IcecastAdminConfig {
        password: Some(SECRET.into()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let login = async |mount: &str, credentials: Option<String>| -> TestResult<String> {
        let header = credentials.map_or(String::new(), |c| format!("Authorization: Basic {c}\r\n"));
        let head = format!(
            "PUT {mount} HTTP/1.1\r\nHost: localhost\r\nContent-Type: audio/mpeg\r\n{header}\r\n"
        );
        let mut socket = TcpStream::connect(server.address).await?;
        socket.write_all(head.as_bytes()).await?;
        Ok(String::from_utf8(self::head(&mut socket).await?)?)
    };
    // Asking without a password, or as somebody else, guesses nothing and is not counted.
    for _ in 0..12 {
        assert!(login("/station.mp3", None).await?.contains(" 401 "));
        let other = Some(STANDARD.encode("nobody:wrong"));
        assert!(login("/station.mp3", other).await?.contains(" 401 "));
    }
    for _ in 0..10 {
        let reply = login("/station.mp3", Some(auth("wrong"))).await?;
        assert!(reply.contains(" 401 "), "{reply}");
    }
    // Even the right password is refused now, but only on that mount.
    let reply = login("/station.mp3", Some(auth(SECRET))).await?;
    assert!(reply.contains(" 429 "), "{reply}");
    assert!(reply.contains("Retry-After: "), "{reply}");
    let other = format!("{SECRET}-other");
    assert!(
        login("/other.mp3", Some(auth(&other)))
            .await?
            .contains(" 200 ")
    );

    // Title updates have their own budget, so the encoder's lockout does not reach them.
    let _encoder = fallback_encoder(&server, "audio/mpeg").await?;
    let title = async |credentials: String| -> TestResult<String> {
        let request = format!(
            "GET /admin/metadata?mount=%2Fother.mp3&mode=updinfo&song=x HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {credentials}\r\n\r\n"
        );
        Ok(String::from_utf8(
            self::request(server.address, request.as_bytes()).await?,
        )?)
    };
    for _ in 0..10 {
        assert!(title(auth("wrong")).await?.contains(" 401 "));
    }
    let reply = title(auth(&other)).await?;
    assert!(
        reply.contains(" 429 ") && reply.contains("retry-after: "),
        "{reply}"
    );
    // The admin login still works, until it is guessed at too: here or on `/admin/stats`.
    assert!(title(basic_admin(SECRET)).await?.contains(" 200 "));
    for _ in 0..10 {
        assert!(title(basic_admin("wrong")).await?.contains(" 401 "));
    }
    assert!(title(basic_admin(SECRET)).await?.contains(" 429 "));
    assert!(admin(&server, "/admin/stats").await?.contains(" 429 "));
    server.stop().await
}

#[tokio::test]
async fn icecast_admin_sets_a_fallback_for_listeners_already_connected() -> TestResult {
    let mut settings = fallback_settings();
    settings.mounts[0].fallback = None;
    settings.icecast_admin = Some(quikcast::config::IcecastAdminConfig {
        password: Some(SECRET.into()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let mut main = source(&server, "PUT", "HTTP/1.1").await?;
    let mut backup = fallback_encoder(&server, "audio/mpeg").await?;
    let mut reader = migration_listener(&server, "/station.mp3").await?;
    hears(&mut main, &mut reader, &mp3_frame(1)).await?;

    let set = "/admin/fallbacks?mount=%2Fstation.mp3&fallback=%2Fother.mp3";
    let head = request(
        server.address,
        format!(
            "HEAD {set} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\n\r\n",
            basic_admin(SECRET)
        )
        .as_bytes(),
    )
    .await?;
    assert!(String::from_utf8_lossy(&head).contains("405"));
    let reply = admin(&server, set).await?;
    assert!(reply.contains("Fallback configured"), "{reply}");
    let mount = management(&server, "GET", "/api/mounts/station.mp3")
        .await?
        .1;
    assert_eq!(mount["fallback"], "/other.mp3");
    for (query, reason) in [
        ("mount=%2Fother.mp3&fallback=%2Fstation.mp3", "loop"),
        ("mount=%2Fstation.mp3&fallback=%2Fmissing", "configuration"),
    ] {
        let reply = admin(&server, &format!("/admin/fallbacks?{query}")).await?;
        assert!(reply.contains(reason), "{reply}");
    }
    // A backup can only take over once it has audio of its own.
    backup.write_all(&mp3_frame(2).repeat(4)).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(main);
    hears(&mut backup, &mut reader, &mp3_frame(2)).await?;
    drop((backup, reader));
    server.stop().await
}

/// A stand-in for the operator's application. It admits `token=good`, gives
/// `token=brief` one second and `token=forever` the largest limit there is, never answers `token=slow`, and refuses the rest.
async fn auth_application() -> TestResult<(SocketAddr, tokio::sync::mpsc::UnboundedReceiver<String>)>
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let sender = sender.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0; 1024];
                loop {
                    let Ok(read @ 1..) = socket.read(&mut chunk).await else {
                        return;
                    };
                    request.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&request);
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request).into_owned();
                let _ = sender.send(text.clone());
                if text.contains("token%3Dslow") {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                let extra = if text.contains("token%3Dgood") {
                    "icecast-auth-user: 1\r\n"
                } else if text.contains("token%3Dbrief") {
                    "icecast-auth-user: 1\r\nicecast-auth-timelimit: 1\r\n"
                } else if text.contains("token%3Dforever") {
                    "icecast-auth-user: 1\r\nicecast-auth-timelimit: 18446744073709551615\r\n"
                } else {
                    "icecast-auth-message: no such token\r\n"
                };
                let reply = format!("HTTP/1.1 200 OK\r\n{extra}content-length: 0\r\n\r\n");
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    Ok((address, receiver))
}

fn url_auth(application: SocketAddr) -> quikcast::config::ListenerAuthConfig {
    quikcast::config::ListenerAuthConfig::Url {
        listener_add: format!("http://{application}/auth"),
        listener_remove: Some(format!("http://{application}/auth")),
        username: None,
        secret_file: None,
        timeout_ms: 500,
        max_pending: 8,
    }
}

async fn called(calls: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> TestResult<String> {
    Ok(timeout(Duration::from_secs(3), calls.recv())
        .await?
        .ok_or("application stopped")?)
}

fn field<'a>(call: &'a str, name: &str) -> Option<&'a str> {
    call.split_once("\r\n\r\n")?
        .1
        .split('&')
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

#[tokio::test]
async fn url_listener_auth_admits_reports_and_removes_listeners() -> TestResult {
    let (application, mut calls) = auth_application().await?;
    let mut settings = config();
    settings.mounts[0].listener_auth = url_auth(application);
    settings.icecast_admin = Some(quikcast::config::IcecastAdminConfig {
        password: Some(SECRET.into()),
        ..Default::default()
    });
    let server = TestServer::start(settings).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;

    let mut reader = TcpStream::connect(server.address).await?;
    let login = STANDARD.encode("ann:s3cret&x");
    reader
        .write_all(
            format!(
                "GET /station.mp3?token=good HTTP/1.1\r\nHost: radio.test:8000\r\nUser-Agent: Player/1\r\nAuthorization: Basic {login}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await?;
    assert!(head(&mut reader).await?.starts_with(b"HTTP/1.0 200"));
    let add = called(&mut calls).await?;
    assert!(add.starts_with("POST /auth HTTP/1.1\r\n"), "{add}");
    for (name, value) in [
        ("action", "listener_add"),
        ("server", "radio.test"),
        ("mount", "%2Fstation.mp3%3Ftoken%3Dgood"),
        ("user", "ann"),
        ("pass", "s3cret%26x"),
        ("ip", "127.0.0.1"),
        ("agent", "Player%2F1"),
    ] {
        assert_eq!(field(&add, name), Some(value), "{name}: {add}");
    }
    let client = field(&add, "client").ok_or("client")?.to_owned();

    // The admin API knows the listener by the id the application was given.
    let listed = admin(&server, "/admin/listclients?mount=%2Fstation.mp3").await?;
    assert!(listed.contains(&format!("<ID>{client}</ID>")), "{listed}");
    let killed = admin(
        &server,
        &format!("/admin/killclient?mount=%2Fstation.mp3&id={client}"),
    )
    .await?;
    assert!(killed.contains("<return>1</return>"), "{killed}");
    encoder.write_all(&mp3_frame(1)).await?;
    let remove = called(&mut calls).await?;
    assert_eq!(
        field(&remove, "action"),
        Some("listener_remove"),
        "{remove}"
    );
    assert_eq!(field(&remove, "client"), Some(client.as_str()));
    assert_eq!(field(&remove, "user"), Some("ann"));
    assert!(field(&remove, "duration").is_some());

    // A playlist keeps the token for the stream URL inside it.
    let playlist = request(
        server.address,
        b"GET /station.mp3.m3u?token=good HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(String::from_utf8_lossy(&playlist).contains("/station.mp3?token=good"));
    drop((encoder, reader));
    server.stop().await
}

#[tokio::test]
async fn url_listener_auth_refuses_and_limits_listeners() -> TestResult {
    let (application, mut calls) = auth_application().await?;
    let mut settings = config();
    settings.mounts[0].listener_auth = url_auth(application);
    let server = TestServer::start(settings).await?;
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let get = |query: &str| {
        format!("GET /station.mp3{query} HTTP/1.1\r\nHost: localhost\r\n\r\n").into_bytes()
    };

    let denied = String::from_utf8(request(server.address, &get("?token=bad")).await?)?;
    assert!(denied.starts_with("HTTP/1.1 401"), "{denied}");
    assert!(denied.to_lowercase().contains("www-authenticate: basic"));
    let call = called(&mut calls).await?;
    assert_eq!(field(&call, "action"), Some("listener_add"));

    // No answer in time refuses, and reports the departure in case it was counted.
    let slow = String::from_utf8(request(server.address, &get("?token=slow")).await?)?;
    assert!(slow.starts_with("HTTP/1.1 503"), "{slow}");
    // The refusal before it sent no removal, so the next call is this one.
    let call = called(&mut calls).await?;
    assert_eq!(field(&call, "action"), Some("listener_add"), "{call}");
    let call = called(&mut calls).await?;
    assert_eq!(field(&call, "action"), Some("listener_remove"), "{call}");

    let brief = timeout(
        Duration::from_secs(4),
        request(server.address, &get("?token=brief")),
    )
    .await??;
    assert!(brief.starts_with(b"HTTP/1.0 200"));
    // A limit too large for the clock is no limit.
    let mut forever = migration_listener(&server, "/station.mp3?token=forever").await?;
    hears(&mut encoder, &mut forever, &mp3_frame(1)).await?;
    drop((encoder, forever));
    server.stop().await
}
