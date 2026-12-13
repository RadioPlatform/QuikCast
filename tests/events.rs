use base64::{Engine, engine::general_purpose::STANDARD};
use quikcast::{
    config::{Config, MountConfig},
    metrics::Metrics,
    server::Server,
};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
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

const MANAGEMENT_TOKEN: &str = "test-management-token-abcdef0123456789";

async fn server() -> TestResult<TestServer> {
    let mut settings = config();
    settings.management = Some(quikcast::config::ManagementConfig {
        token: Some(MANAGEMENT_TOKEN.into()),
        token_file: None,
        ..Default::default()
    });
    TestServer::start(settings).await
}
async fn api(
    server: &TestServer,
    method: &str,
    path: &str,
) -> TestResult<(u16, serde_json::Value)> {
    let response = request(
        server.admin,
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {MANAGEMENT_TOKEN}\r\n\r\n").as_bytes(),
    )
    .await?;
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("framing")?;
    let code = std::str::from_utf8(&response[..split])?
        .split_whitespace()
        .nth(1)
        .ok_or("status")?
        .parse()?;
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

/// An open `/api/events` connection that accumulates what the server has written.
struct Subscriber {
    socket: TcpStream,
    head: String,
    text: String,
}
impl Subscriber {
    async fn open(server: &TestServer, query: &str, extra: &str) -> TestResult<Self> {
        let mut socket = TcpStream::connect(server.admin).await?;
        socket
            .write_all(format!("GET /api/events{query} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {MANAGEMENT_TOKEN}\r\n{extra}\r\n").as_bytes())
            .await?;
        let head = String::from_utf8(head(&mut socket).await?)?;
        Ok(Self {
            socket,
            head,
            text: String::new(),
        })
    }
    /// Read until `needle` appears in the stream text; returns everything read so far.
    async fn until(&mut self, needle: &str) -> TestResult<&str> {
        timeout(Duration::from_secs(3), async {
            while !self.text.contains(needle) {
                let mut buffer = [0; 4096];
                let read = self.socket.read(&mut buffer).await?;
                if read == 0 {
                    return Err::<(), Box<dyn std::error::Error + Send + Sync>>(
                        format!("stream ended before {needle:?}; got {:?}", self.text).into(),
                    );
                }
                self.text
                    .push_str(&String::from_utf8_lossy(&buffer[..read]));
            }
            Ok(())
        })
        .await
        .map_err(|_| format!("timed out waiting for {needle:?}; got {:?}", self.text))??;
        Ok(&self.text)
    }
    /// Every `(seq, event, data)` read so far, in order.
    fn events(&self) -> Vec<(u64, String, serde_json::Value)> {
        self.text
            .split("\n\n")
            .filter_map(|block| {
                let id = block.lines().find_map(|l| l.strip_prefix("id: "))?;
                let kind = block.lines().find_map(|l| l.strip_prefix("event: "))?;
                let data = block.lines().find_map(|l| l.strip_prefix("data: "))?;
                Some((
                    id.rsplit(':').next()?.parse().ok()?,
                    kind.to_owned(),
                    serde_json::from_str(data).ok()?,
                ))
            })
            .collect()
    }
    fn epoch(&self) -> Option<String> {
        self.events()
            .first()
            .and_then(|(_, _, d)| d["epoch"].as_str().map(str::to_owned))
    }
    async fn event(&mut self, kind: &str) -> TestResult<(u64, serde_json::Value)> {
        let needle = format!("event: {kind}\n");
        self.until(&needle).await?;
        self.events()
            .into_iter()
            .find(|(_, k, _)| k == kind)
            .map(|(seq, _, data)| (seq, data))
            .ok_or_else(|| "event not parsed".into())
    }
}

#[tokio::test]
async fn events_need_the_management_token_and_valid_requests() -> TestResult {
    let server = server().await?;
    let anonymous = request(
        server.admin,
        b"GET /api/events HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(
        anonymous.starts_with(b"HTTP/1.1 401"),
        "{}",
        String::from_utf8_lossy(&anonymous)
    );
    assert!(String::from_utf8_lossy(&anonymous).contains("\"code\":\"unauthorized\""));
    let wrong = request(
        server.admin,
        b"GET /api/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer nope\r\n\r\n",
    )
    .await?;
    assert!(wrong.starts_with(b"HTTP/1.1 401"));
    assert_eq!(api(&server, "POST", "/api/events").await?.0, 405);
    assert_eq!(api(&server, "GET", "/api/events?after=x").await?.0, 400);
    assert_eq!(api(&server, "GET", "/api/events?bogus=1").await?.0, 400);
    let (_, info) = api(&server, "GET", "/api/server").await?;
    assert!(
        info["capabilities"]
            .as_array()
            .ok_or("capabilities")?
            .iter()
            .any(|c| c == "listener-events")
    );
    let subscriber = Subscriber::open(&server, "", "").await?;
    assert!(
        subscriber.head.starts_with("HTTP/1.1 200"),
        "{}",
        subscriber.head
    );
    let lower = subscriber.head.to_lowercase();
    assert!(lower.contains("content-type: text/event-stream"));
    assert!(lower.contains("cache-control: no-store"));
    drop(subscriber);
    server.stop().await
}

#[tokio::test]
async fn real_listeners_produce_connected_and_disconnected_events() -> TestResult {
    let server = server().await?;
    let mut feed = Subscriber::open(&server, "", "").await?;
    let (_, reset) = feed.event("reset").await?;
    assert_eq!(reset["reason"], "no_cursor");
    assert_eq!(reset["seq"], 0);
    let mut encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let (_, up) = feed.event("source.connected").await?;
    assert_eq!(up["mount"], "/station.mp3");
    let mut client = TcpStream::connect(server.address).await?;
    client
        .write_all(
            b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\nUser-Agent: Event Test\r\n\r\n",
        )
        .await?;
    head(&mut client).await?;
    let (connected_seq, connected) = feed.event("listener.connected").await?;
    assert_eq!(connected["mount"], "/station.mp3");
    assert_eq!(connected["requested_mount"], "/station.mp3");
    assert_eq!(connected["ip"], "127.0.0.1");
    assert_eq!(connected["user_agent"], "Event Test");
    assert!(connected["connected_at"].as_u64().ok_or("connected_at")? > 0);
    // The id is the one /api/listeners reports.
    let (_, page) = api(&server, "GET", "/api/listeners?mount=%2Fstation.mp3").await?;
    assert_eq!(page["items"][0]["id"], connected["id"]);
    encoder.write_all(&AUDIO[..4096]).await?;
    let mut audio = vec![0; 4096];
    client.read_exact(&mut audio).await?;
    drop(client);
    let (disconnected_seq, gone) = feed.event("listener.disconnected").await?;
    assert!(disconnected_seq > connected_seq);
    assert_eq!(gone["id"], connected["id"]);
    assert_eq!(gone["mount"], "/station.mp3");
    assert_eq!(gone["reason"], "client_disconnected");
    assert!(gone["bytes_sent"].as_u64().ok_or("bytes_sent")? >= 4096);
    assert!(gone["duration_ms"].is_u64());
    // Sequence numbers are strictly increasing on the wire.
    let seqs: Vec<u64> = feed.events().iter().skip(1).map(|(s, _, _)| *s).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
    drop(encoder);
    let (_, down) = feed.event("source.disconnected").await?;
    assert_eq!(down["mount"], "/station.mp3");
    drop(feed);
    server.stop().await
}

#[tokio::test]
async fn reconnecting_with_a_cursor_replays_only_what_was_missed() -> TestResult {
    let server = server().await?;
    let mut first = Subscriber::open(&server, "", "").await?;
    first.event("reset").await?;
    let epoch = first.epoch().ok_or("epoch")?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let mut client = TcpStream::connect(server.address).await?;
    client
        .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    head(&mut client).await?;
    let (connected_seq, connected) = first.event("listener.connected").await?;
    // The subscriber goes away; the listener leaves while nobody is watching.
    drop(first);
    drop(client);
    until(|| metric(&server.metrics, "active_listeners") == 0).await?;
    // Resume by query, by Last-Event-ID, and with a matching epoch: all replay the departure.
    for (query, extra) in [
        (format!("?after={connected_seq}"), String::new()),
        (
            format!("?after={connected_seq}&epoch={epoch}"),
            String::new(),
        ),
        (
            String::new(),
            format!("Last-Event-ID: {epoch}:{connected_seq}\r\n"),
        ),
    ] {
        let mut resumed = Subscriber::open(&server, &query, &extra).await?;
        let (_, gone) = resumed.event("listener.disconnected").await?;
        assert_eq!(gone["id"], connected["id"]);
        let kinds: Vec<String> = resumed.events().into_iter().map(|(_, k, _)| k).collect();
        assert_eq!(kinds, ["listener.disconnected"], "{query} {extra}");
    }
    // A cursor already at the head replays nothing and keeps the stream open.
    let head_seq = connected_seq + 1;
    let mut caught_up = Subscriber::open(&server, &format!("?after={head_seq}"), "").await?;
    caught_up.until("retry:").await?;
    assert!(caught_up.events().is_empty());
    drop(caught_up);
    server.stop().await
}

#[tokio::test]
async fn unusable_cursors_get_a_reset_at_the_current_head() -> TestResult {
    let server = server().await?;
    let mut arm = Subscriber::open(&server, "", "").await?;
    arm.event("reset").await?;
    let _encoder = source(&server, "PUT", "HTTP/1.1").await?;
    let (head_seq, _) = arm.event("source.connected").await?;
    let epoch = arm.epoch().ok_or("epoch")?;
    for (query, extra, reason) in [
        (
            format!("?after={}", head_seq + 100),
            String::new(),
            "cursor_unknown",
        ),
        (
            format!("?after=1&epoch={}", "0".repeat(16)),
            String::new(),
            "epoch_changed",
        ),
        (
            String::new(),
            format!("Last-Event-ID: {}:1\r\n", "f".repeat(16)),
            "epoch_changed",
        ),
        (String::new(), String::new(), "no_cursor"),
    ] {
        let mut stale = Subscriber::open(&server, &query, &extra).await?;
        let (seq, reset) = stale.event("reset").await?;
        assert_eq!(reset["reason"], reason, "{query} {extra}");
        assert_eq!(reset["epoch"], epoch.as_str());
        assert_eq!(seq, head_seq);
        assert_eq!(reset["seq"], head_seq);
    }
    drop(arm);
    server.stop().await
}

#[tokio::test]
async fn shutdown_closes_open_subscribers() -> TestResult {
    let server = server().await?;
    let mut feed = Subscriber::open(&server, "", "").await?;
    feed.event("reset").await?;
    let shutdown = server.shutdown.clone();
    shutdown.cancel();
    // The stream ends instead of hanging until the client gives up.
    let mut rest = Vec::new();
    timeout(Duration::from_secs(3), feed.socket.read_to_end(&mut rest)).await??;
    server.stop().await
}
