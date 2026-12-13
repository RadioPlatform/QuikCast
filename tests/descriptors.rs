//! Descriptor exhaustion: `accept()` failing with EMFILE must pause accepting, not stop the
//! server, and admission must fit inside the process's open-file limit.
#![cfg(unix)]
use base64::{Engine, engine::general_purpose::STANDARD};
use quikcast::{
    config::{Config, MountConfig},
    descriptors,
    metrics::Metrics,
    server::Server,
};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SECRET: &str = "0123456789abcdef-machine-credential";

// The soft limit is process-wide, so these tests must not overlap.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct RestoreLimit(Rlimit);
impl Drop for RestoreLimit {
    fn drop(&mut self) {
        let _ = setrlimit(Resource::Nofile, self.0);
    }
}

fn config() -> Config {
    let mut config = Config::default();
    config.limits.max_connections = 64;
    config.limits.max_handshakes = 16;
    config.limits.max_listeners = 32;
    config.limits.listeners_per_mount = 32;
    config.limits.header_timeout_ms = 5000;
    config.limits.source_timeout_ms = 5000;
    config.limits.shutdown_timeout_ms = 2000;
    config.mounts = vec![MountConfig {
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
    }];
    config
}

fn metric(metrics: &Metrics, name: &str) -> u64 {
    metrics
        .render(true)
        .lines()
        .find_map(|line| {
            line.strip_prefix(&format!("{name} "))
                .or_else(|| line.strip_prefix(name))
                .and_then(|value| value.trim().parse().ok())
        })
        .unwrap_or(0)
}

async fn head(socket: &mut TcpStream) -> TestResult<Vec<u8>> {
    timeout(Duration::from_secs(3), async {
        let mut response = Vec::new();
        loop {
            let mut byte = [0];
            socket.read_exact(&mut byte).await?;
            response.push(byte[0]);
            if response.ends_with(b"\r\n\r\n") {
                return Ok(response);
            }
        }
    })
    .await?
}

struct Running {
    address: SocketAddr,
    metrics: Arc<Metrics>,
    shutdown: tokio_util::sync::CancellationToken,
    task: tokio::task::JoinHandle<Result<(), quikcast::error::Error>>,
}
async fn start(descriptor_limit: Option<u64>) -> TestResult<Running> {
    let mut config = config();
    config.listen = ([127, 0, 0, 1], 0).into();
    config.admin_listen = ([127, 0, 0, 1], 0).into();
    let mut bound = Server::new(config)?.bind().await?;
    if let Some(soft) = descriptor_limit {
        bound = bound.with_descriptor_limit(soft);
    }
    let address = bound.address()?;
    let metrics = bound.metrics();
    let shutdown = bound.shutdown_token();
    let task = tokio::spawn(bound.run());
    Ok(Running {
        address,
        metrics,
        shutdown,
        task,
    })
}
impl Running {
    async fn source(&self) -> TestResult<TcpStream> {
        let mut socket = TcpStream::connect(self.address).await?;
        let auth = STANDARD.encode(format!("source:{SECRET}"));
        socket
            .write_all(format!("PUT /station.mp3 HTTP/1.1\r\nHost: x\r\nAuthorization: Basic {auth}\r\nContent-Type: audio/mpeg\r\nIce-Name: Test Station\r\nIce-Audio-Info: bitrate=128;samplerate=44100;channels=2\r\n\r\n").as_bytes())
            .await?;
        let response = head(&mut socket).await?;
        assert!(
            response.starts_with(b"HTTP/1.0 200"),
            "{}",
            String::from_utf8_lossy(&response)
        );
        // The server sends the 200 first and marks the mount as streaming a moment later, so a
        // listener connecting straight away can still see "not found". Wait for the mount.
        until(|| metric(&self.metrics, "active_sources") >= 1).await?;
        Ok(socket)
    }
    async fn listener(&self) -> TestResult<TcpStream> {
        let mut socket = TcpStream::connect(self.address).await?;
        socket
            .write_all(b"GET /station.mp3 HTTP/1.1\r\nHost: x\r\n\r\n")
            .await?;
        let response = head(&mut socket).await?;
        assert!(
            response.starts_with(b"HTTP/1.0 200"),
            "{}",
            String::from_utf8_lossy(&response)
        );
        Ok(socket)
    }
    async fn stop(self) -> TestResult {
        self.shutdown.cancel();
        timeout(Duration::from_secs(5), self.task).await???;
        Ok(())
    }
}

async fn until(mut check: impl FnMut() -> bool) -> TestResult {
    timeout(Duration::from_secs(5), async {
        while !check() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn emfile_pauses_accepts_without_stopping_server_and_recovers() -> TestResult {
    let _serial = SERIAL.lock().await;
    let server = start(None).await?;
    let mut source = server.source().await?;
    let mut listener = server.listener().await?;
    source.write_all(&[0xff; 4096]).await?;
    let mut buffer = [0; 1024];
    assert!(timeout(Duration::from_secs(2), listener.read(&mut buffer)).await?? > 0);

    // Fill every free descriptor below a lowered limit, then free exactly one for the client:
    // its connect completes in the kernel backlog, but the server has none left for accept().
    let original = getrlimit(Resource::Nofile);
    let _restore = RestoreLimit(original);
    let open = descriptors::open_count().ok_or("no descriptor listing")?;
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(open + 16),
            maximum: original.maximum,
        },
    )?;
    let mut ballast = Vec::new();
    while let Ok(file) = std::fs::File::open("/dev/null") {
        ballast.push(file);
    }
    drop(ballast.pop());
    let pending = TcpStream::connect(server.address).await?;
    until(|| metric(&server.metrics, "accept_errors_total") > 0).await?;

    // Backoff: a spinning accept loop would record thousands of errors in this window.
    sleep(Duration::from_millis(300)).await;
    let errors = metric(&server.metrics, "accept_errors_total");
    assert!(errors <= 20, "accept loop is spinning: {errors} errors");
    assert!(!server.task.is_finished(), "EMFILE stopped the server");

    // Established source and listener are unaffected and the source is not backpressured.
    source.write_all(&[0xff; 4096]).await?;
    assert!(timeout(Duration::from_secs(2), listener.read(&mut buffer)).await?? > 0);
    assert_eq!(metric(&server.metrics, "active_sources"), 1);
    assert_eq!(metric(&server.metrics, "active_listeners"), 1);

    // Releasing descriptors lets the queued connection through.
    drop(ballast);
    // Whether the kernel keeps the connection that hit EMFILE queued is platform-specific, so
    // recovery is judged on a fresh connection.
    drop(pending);
    let _recovered = timeout(Duration::from_secs(5), server.listener()).await??;
    until(|| metric(&server.metrics, "active_listeners") == 2).await?;

    let metrics = server.metrics.clone();
    server.stop().await?;
    assert_eq!(metric(&metrics, "active_sources"), 0);
    assert_eq!(metric(&metrics, "active_listeners"), 0);
    let rendered = metrics.render(true);
    assert!(rendered.contains("source_disconnects_total{reason=\"shutdown\"} 1"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn source_disconnect_and_listener_churn_do_not_leak_descriptors() -> TestResult {
    let _serial = SERIAL.lock().await;
    let server = start(None).await?;
    let cycle = || async {
        let source = server.source().await?;
        let mut listeners = Vec::new();
        for _ in 0..8 {
            listeners.push(server.listener().await?);
        }
        // Source loss ends its listeners; every socket on both sides must be released.
        drop(source);
        let mut byte = [0];
        for listener in &mut listeners {
            let _ = timeout(Duration::from_secs(5), listener.read(&mut byte)).await?;
        }
        drop(listeners);
        until(|| {
            metric(&server.metrics, "active_sources") == 0
                && metric(&server.metrics, "active_listeners") == 0
        })
        .await
    };
    // Warm up lazily created descriptors (reactor, signal pipes) before measuring.
    cycle().await?;
    sleep(Duration::from_millis(200)).await;
    let baseline = descriptors::open_count().ok_or("no descriptor listing")?;
    for _ in 0..20 {
        cycle().await?;
    }
    sleep(Duration::from_millis(200)).await;
    let after = descriptors::open_count().ok_or("no descriptor listing")?;
    assert!(
        after <= baseline + 2,
        "descriptors grew from {baseline} to {after}"
    );
    server.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admission_is_capped_by_the_open_file_limit() -> TestResult {
    let _serial = SERIAL.lock().await;
    // A 170-descriptor limit leaves 10 public connections after the admin and headroom reserve.
    let cap = descriptors::public_cap(170, 64);
    assert_eq!(cap, 10);
    let server = start(Some(170)).await?;
    assert_eq!(metric(&server.metrics, "open_files_limit"), 170);
    let mut held = Vec::new();
    for _ in 0..cap {
        held.push(TcpStream::connect(server.address).await?);
    }
    // The held connections may still be registering; the first refused connection is closed
    // without a response.
    timeout(Duration::from_secs(10), async {
        loop {
            let mut extra = TcpStream::connect(server.address).await?;
            let mut byte = [0];
            if let Ok(Ok(0)) = timeout(Duration::from_millis(500), extra.read(&mut byte)).await {
                return Ok::<_, std::io::Error>(());
            }
        }
    })
    .await??;
    assert!(metric(&server.metrics, "admission_rejections_total") >= 1);
    drop(held);
    // Capacity returns once the held connections close.
    let _again = timeout(Duration::from_secs(10), async {
        loop {
            let mut socket = TcpStream::connect(server.address).await?;
            socket
                .write_all(b"GET /missing HTTP/1.1\r\nHost: x\r\n\r\n")
                .await?;
            if head(&mut socket).await.is_ok() {
                return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(socket);
            }
        }
    })
    .await??;
    server.stop().await
}
