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
const AUDIO: &[u8] = include_bytes!("../fixtures/icecast/2.5.0/tone.mp3");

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
            username: "source".into(),
            secret: Some(SECRET.into()),
            secret_file: None,
        },
        MountConfig {
            path: "/other.mp3".into(),
            username: "source".into(),
            secret: Some(format!("{SECRET}-other")),
            secret_file: None,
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
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\nIcy-MetaData: 1\r\n\r\n")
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
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: x\r\n\r\n")
        .await?;
    assert!(head(&mut stopped).await?.starts_with(b"HTTP/1.0 200"));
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
