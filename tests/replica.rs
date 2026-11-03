use base64::{Engine, engine::general_purpose::STANDARD};
use quikcast::server::Server;
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SOURCE: &str = "source-secret-0123456789abcdef";
const REPLICA: &str = "replica-secret-0123456789";

struct Running {
    public: SocketAddr,
    shutdown: CancellationToken,
    task: Option<JoinHandle<std::result::Result<(), quikcast::error::Error>>>,
}
impl Running {
    async fn start(server: Server) -> Result<Self> {
        let bound = server.bind().await?;
        let running = Self {
            public: bound.address()?,
            shutdown: bound.shutdown_token(),
            task: Some(tokio::spawn(bound.run())),
        };
        Ok(running)
    }
    async fn stop(mut self) -> Result {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            timeout(Duration::from_secs(8), task).await???;
        }
        Ok(())
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn head(socket: &mut TcpStream) -> Result<String> {
    timeout(Duration::from_secs(5), async {
        let mut out = Vec::new();
        while !out.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).await?;
            out.push(byte[0]);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    })
    .await?
}
async fn get(
    address: SocketAddr,
    path: &str,
    authorization: Option<&str>,
) -> Result<(String, Vec<u8>)> {
    let mut socket = TcpStream::connect(address).await?;
    let auth = authorization
        .map(|value| format!("Authorization: Basic {}\r\n", STANDARD.encode(value)))
        .unwrap_or_default();
    socket
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Connection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    let head = head(&mut socket).await?;
    let mut body = Vec::new();
    if !head.starts_with("HTTP/1.0 200 OK\r\nServer") && head.contains("audio/") {
        // Streams never end; read a little and stop.
        let mut chunk = vec![0; 2048];
        let n = timeout(Duration::from_secs(5), socket.read(&mut chunk)).await??;
        body.extend_from_slice(&chunk[..n]);
    } else {
        let _ = timeout(Duration::from_secs(2), socket.read_to_end(&mut body)).await;
    }
    Ok((head, body))
}

fn frame() -> Vec<u8> {
    let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
    frame.extend(std::iter::repeat_n(0x55, 413));
    frame
}
/// An encoder that keeps sending valid MP3 frames until cancelled.
async fn encoder(
    address: SocketAddr,
    path: &str,
    stop: CancellationToken,
) -> Result<JoinHandle<()>> {
    let mut socket = TcpStream::connect(address).await?;
    socket
        .write_all(
            format!(
                "PUT {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\nIce-Name: Test\r\n\r\n",
                STANDARD.encode(format!("source:{SOURCE}"))
            )
            .as_bytes(),
        )
        .await?;
    let reply = head(&mut socket).await?;
    assert!(reply.starts_with("HTTP/1.0 200"), "{reply}");
    Ok(tokio::spawn(async move {
        let frame = frame();
        loop {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = sleep(Duration::from_millis(15)) => {
                    if socket.write_all(&frame).await.is_err() {
                        return;
                    }
                }
            }
        }
    }))
}

fn temp_dir() -> Result<PathBuf> {
    let mut id = [0u8; 8];
    getrandom::fill(&mut id)?;
    let dir = std::env::temp_dir().join(format!("quikcast-replica-{}", u64::from_le_bytes(id)));
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

#[tokio::test]
async fn primary_lists_only_public_mounts_to_authorized_replicas() -> Result {
    let dir = temp_dir()?;
    std::fs::write(
        dir.join("signing-key"),
        "a-long-signing-key-0123456789abcdefghij",
    )?;
    let path = dir.join("primary.toml");
    std::fs::write(
        &path,
        format!(
            "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n[primary]\nsecret='{REPLICA}'\n[[mount]]\npath='/radio.mp3'\nsecret='{SOURCE}'\n[[mount]]\npath='/other.mp3'\nsecret='{SOURCE}'\n[[mount]]\npath='/private.mp3'\nsecret='{SOURCE}'\n[mount.listener_auth]\ntype='signed_url'\nsecret_file='signing-key'\n"
        ),
    )?;
    let server = Running::start(Server::from_path(&path)?).await?;
    let (unauthorized, _) = get(server.public, "/api/streams", None).await?;
    assert!(
        unauthorized.starts_with("HTTP/1.1 401") || unauthorized.starts_with("HTTP/1.0 401"),
        "{unauthorized}"
    );
    let (wrong, _) = get(
        server.public,
        "/api/streams",
        Some("replica:not-the-secret-0000"),
    )
    .await?;
    assert!(wrong.contains(" 401 "), "{wrong}");
    let (ok, body) = get(
        server.public,
        "/api/streams",
        Some(&format!("replica:{REPLICA}")),
    )
    .await?;
    assert!(ok.contains(" 200 "), "{ok}");
    let listing: serde_json::Value = serde_json::from_slice(&body)?;
    let paths: Vec<_> = listing["streams"]
        .as_array()
        .ok_or("streams")?
        .iter()
        .map(|s| s["path"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(paths, ["/other.mp3", "/radio.mp3"]);
    assert!(!ok.to_lowercase().contains("set-cookie"));
    server.stop().await?;
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[tokio::test]
async fn replica_follows_the_primary_and_relays_on_demand() -> Result {
    let dir = temp_dir()?;
    let primary_path = dir.join("primary.toml");
    std::fs::write(
        &primary_path,
        format!(
            "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n[primary]\nsecret='{REPLICA}'\n[[mount]]\npath='/radio.mp3'\nsecret='{SOURCE}'\n[[mount]]\npath='/other.mp3'\nsecret='{SOURCE}'\n"
        ),
    )?;
    let primary = Running::start(Server::from_path(&primary_path)?).await?;
    let stop = CancellationToken::new();
    let radio = encoder(primary.public, "/radio.mp3", stop.clone()).await?;

    let replica_path = dir.join("replica.toml");
    std::fs::write(
        &replica_path,
        format!(
            "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n[replica]\nprimary='http://{}'\nsecret='{REPLICA}'\nrefresh_secs=5\nonly=['/radio.mp3']\n",
            primary.public
        ),
    )?;
    let replica = Running::start(Server::from_path(&replica_path)?).await?;

    // The replica discovers the mount, wakes its on-demand relay for the first listener,
    // and serves the primary's audio.
    let deadline = Instant::now() + Duration::from_secs(20);
    let body = loop {
        let (head, body) = get(replica.public, "/radio.mp3", None).await?;
        if head.contains(" 200 ") && !body.is_empty() {
            break body;
        }
        assert!(
            Instant::now() < deadline,
            "replica never served /radio.mp3: {head}"
        );
        sleep(Duration::from_millis(300)).await;
    };
    assert!(body.windows(64).any(|w| w.iter().all(|b| *b == 0x55)));
    // `only` keeps other mounts off the replica.
    let (other, _) = get(replica.public, "/other.mp3", None).await?;
    assert!(other.contains(" 404 "), "{other}");

    stop.cancel();
    radio.await?;
    replica.stop().await?;
    primary.stop().await?;
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[tokio::test]
async fn primary_redirects_listeners_to_announced_replicas() -> Result {
    let dir = temp_dir()?;
    let primary_path = dir.join("primary.toml");
    std::fs::write(
        &primary_path,
        format!(
            "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n[primary]\nsecret='{REPLICA}'\nredirect_after=0\n[[mount]]\npath='/radio.mp3'\nsecret='{SOURCE}'\n"
        ),
    )?;
    let primary = Running::start(Server::from_path(&primary_path)?).await?;
    let stop = CancellationToken::new();
    let radio = encoder(primary.public, "/radio.mp3", stop.clone()).await?;
    // With nobody announced yet, a listener is served directly.
    let (direct, body) = get(primary.public, "/radio.mp3", None).await?;
    assert!(direct.contains(" 200 "), "{direct}");
    assert!(!body.is_empty());

    let port = {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        probe.local_addr()?.port()
    };
    let replica_path = dir.join("replica.toml");
    std::fs::write(
        &replica_path,
        format!(
            "listen='127.0.0.1:{port}'\nadmin_listen='127.0.0.1:0'\n[replica]\nprimary='http://{}'\nsecret='{REPLICA}'\nrefresh_secs=5\npublic_url='http://127.0.0.1:{port}'\n",
            primary.public
        ),
    )?;
    let replica = Running::start(Server::from_path(&replica_path)?).await?;

    // The replica announces itself and the streams it follows on its second check.
    let deadline = Instant::now() + Duration::from_secs(40);
    let location = loop {
        let (head, _) = get(primary.public, "/radio.mp3", None).await?;
        if head.contains(" 302 ") {
            let line = head
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("location:"))
                .ok_or("no Location header")?;
            break line["location:".len()..].trim().to_owned();
        }
        assert!(Instant::now() < deadline, "never redirected: {head}");
        sleep(Duration::from_millis(500)).await;
    };
    assert_eq!(location, format!("http://127.0.0.1:{port}/radio.mp3"));

    // A replica's own audio request is marked and must not be bounced.
    let mut socket = TcpStream::connect(primary.public).await?;
    socket
        .write_all(b"GET /radio.mp3 HTTP/1.1\r\nHost: localhost\r\nX-Quikcast-Replica: 1\r\n\r\n")
        .await?;
    let marked = head(&mut socket).await?;
    assert!(marked.contains(" 200 "), "{marked}");

    // Following the redirect reaches the replica, which serves the stream.
    let (served, body) = get(replica.public, "/radio.mp3", None).await?;
    assert!(served.contains(" 200 "), "{served}");
    assert!(!body.is_empty());

    stop.cancel();
    radio.await?;
    replica.stop().await?;
    primary.stop().await?;
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
