use base64::{Engine, engine::general_purpose::STANDARD};
use quikcast::{
    error::Error,
    server::{ReloadHandle, Server},
};
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SECRET: &str = "source-secret-0123456789abcdef";
const ROTATED: &str = "rotated-source-secret-0123456789abcdef";
const TOKEN: &str = "management-token-0123456789abcdef";
const NEW_TOKEN: &str = "new-management-token-0123456789abcdef";
const HLS: &str = "hls-producer-secret-0123456789abcdef";
const NEW_HLS: &str = "new-hls-producer-secret-0123456789abcdef";
const AUDIO: &[u8] = include_bytes!("../fixtures/audio/tone.mp3");
struct Files(PathBuf);
impl Files {
    fn new() -> Result<Self> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir = std::env::temp_dir().join(format!(
            "quikcast-reload-integration-{}-{}",
            std::process::id(),
            u64::from_le_bytes(id)
        ));
        std::fs::create_dir(&dir)?;
        for (name, value) in [("source", SECRET), ("token", TOKEN), ("hls", HLS)] {
            std::fs::write(dir.join(name), value)?;
        }
        Ok(Self(dir))
    }
    fn path(&self) -> PathBuf {
        self.0.join("quikcast.toml")
    }
    fn write(&self, text: &str) -> Result {
        std::fs::write(self.path(), text)?;
        Ok(())
    }
}
impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn config(extra: &str) -> String {
    format!(
        "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n{extra}\n[management]\ntoken_file='token'\n[limits]\nmax_connections=64\nmax_handshakes=16\nmax_listeners=16\nlisteners_per_mount=16\njoin_bytes=0\nshutdown_timeout_ms=1000\n[[mounts]]\npath='/radio'\nsecret_file='source'\n[[mounts]]\npath='/backup'\nsecret_file='source'\n"
    )
}
struct Harness {
    public: SocketAddr,
    admin: SocketAddr,
    reload: ReloadHandle,
    shutdown: CancellationToken,
    task: Option<tokio::task::JoinHandle<std::result::Result<(), Error>>>,
}
impl Harness {
    async fn start(files: &Files) -> Result<Self> {
        let bound = Server::from_path(&files.path())?.bind().await?;
        Ok(Self {
            public: bound.address()?,
            admin: bound.admin_address()?,
            reload: bound.reload_handle(),
            shutdown: bound.shutdown_token(),
            task: Some(tokio::spawn(bound.run())),
        })
    }
    async fn stop(mut self) -> Result {
        self.shutdown.cancel();
        timeout(
            Duration::from_secs(3),
            self.task.take().ok_or("missing server task")?,
        )
        .await???;
        Ok(())
    }
    async fn api(&self, method: &str, path: &str, token: &str) -> Result<(u16, serde_json::Value)> {
        let response = request(self.admin, format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n")).await?;
        Ok((
            status(&response)?,
            serde_json::from_slice(body(&response)?)?,
        ))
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
fn basic(user: &str, secret: &str) -> String {
    STANDARD.encode(format!("{user}:{secret}"))
}
fn status(bytes: &[u8]) -> Result<u16> {
    Ok(std::str::from_utf8(bytes)?
        .split_whitespace()
        .nth(1)
        .ok_or("no status")?
        .parse()?)
}
fn body(bytes: &[u8]) -> Result<&[u8]> {
    Ok(&bytes[bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no header")?
        + 4..])
}
async fn request(address: SocketAddr, text: String) -> Result<Vec<u8>> {
    let mut socket = TcpStream::connect(address).await?;
    socket.write_all(text.as_bytes()).await?;
    let mut bytes = Vec::new();
    timeout(Duration::from_secs(3), socket.read_to_end(&mut bytes)).await??;
    Ok(bytes)
}
async fn head(socket: &mut TcpStream) -> Result<Vec<u8>> {
    timeout(Duration::from_secs(3), async {
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).await?;
            bytes.push(byte[0]);
            if bytes.len() > 16384 {
                return Err("oversized header".into());
            }
        }
        Ok(bytes)
    })
    .await?
}
async fn source(address: SocketAddr, secret: &str) -> Result<TcpStream> {
    let mut socket = TcpStream::connect(address).await?;
    socket.write_all(format!("PUT /radio HTTP/1.0\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\n\r\n",basic("source",secret)).as_bytes()).await?;
    assert_eq!(status(&head(&mut socket).await?)?, 200);
    Ok(socket)
}
async fn listener(address: SocketAddr) -> Result<TcpStream> {
    let mut socket = TcpStream::connect(address).await?;
    socket.write_all(b"GET /radio HTTP/1.0\r\n\r\n").await?;
    assert_eq!(status(&head(&mut socket).await?)?, 200);
    Ok(socket)
}

#[tokio::test]
async fn live_sessions_survive_policy_and_all_local_credential_rotation() -> Result {
    let files = Files::new()?;
    let original = config("[hls]\nsecret_file='hls'\ncors_origin='https://old.example'");
    files.write(&original)?;
    let server = Harness::start(&files).await?;
    let mut producer = source(server.public, SECRET).await?;
    let mut player = listener(server.public).await?;
    producer.write_all(&AUDIO[..4096]).await?;
    let mut received = [0; 4096];
    timeout(Duration::from_secs(3), player.read_exact(&mut received)).await??;
    assert_eq!(received, &AUDIO[..4096]);
    let registered=request(server.admin,format!("PUT /internal/v1/hls/streams/live HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Length: 0\r\n\r\n",basic("hls",HLS))).await?;
    assert_eq!(status(&registered)?, 201);
    let stored_generation =
        serde_json::from_slice::<serde_json::Value>(body(&registered)?)?["generation"].clone();
    std::fs::write(files.0.join("source"), ROTATED)?;
    std::fs::write(files.0.join("token"), NEW_TOKEN)?;
    std::fs::write(files.0.join("hls"), NEW_HLS)?;
    let blocked=original.replace("https://old.example","https://new.example").replace("path='/radio'\nsecret_file='source'","path='/radio'\nsecret_file='source'\n[mounts.source_access]\nip_deny=['127.0.0.1']\n[mounts.access]\nip_deny=['127.0.0.1']");
    files.write(&blocked)?;
    assert_eq!(server.reload.reload().await?, 2);
    producer.write_all(&AUDIO[..4096]).await?;
    timeout(Duration::from_secs(3), player.read_exact(&mut received)).await??;
    assert_eq!(received, &AUDIO[..4096]);
    assert_eq!(
        status(&request(server.public, "GET /radio HTTP/1.0\r\n\r\n".into()).await?)?,
        403
    );
    assert_eq!(
        status(&request(server.public, "HEAD /radio HTTP/1.0\r\n\r\n".into()).await?)?,
        403
    );
    assert_eq!(status(&request(server.public,format!("PUT /radio HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\nContent-Length: 1000000\r\nExpect: 100-continue\r\n\r\n",basic("source",ROTATED))).await?)?,403);
    assert_eq!(server.api("GET", "/api/server", TOKEN).await?.0, 401);
    let (code, info) = server.api("GET", "/api/server", NEW_TOKEN).await?;
    assert_eq!(code, 200);
    assert_eq!(info["config_generation"], 2);
    assert_eq!(
        server.api("GET", "/api/sources/radio", NEW_TOKEN).await?.1["generation"],
        1
    );
    for (credential, expected) in [(HLS, 401), (NEW_HLS, 200)] {
        let response=request(server.admin,format!("GET /internal/v1/hls/streams/live HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\n\r\n",basic("hls",credential))).await?;
        assert_eq!(status(&response)?, expected);
        if expected == 200 {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(body(&response)?)?["generation"],
                stored_generation
            );
        }
    }
    let cors = request(
        server.public,
        "OPTIONS /hls/live/master.m3u8 HTTP/1.1\r\nHost: localhost\r\n\r\n".into(),
    )
    .await?;
    assert_eq!(status(&cors)?, 204);
    assert!(String::from_utf8_lossy(&cors).contains("https://new.example"));
    let metadata = |secret| {
        format!(
            "GET /api/metadata?mount=%2Fradio&mode=updinfo&song=Rotated HTTP/1.0\r\nAuthorization: Basic {}\r\n\r\n",
            basic("source", secret)
        )
    };
    assert_eq!(
        status(&request(server.public, metadata(SECRET)).await?)?,
        401
    );
    assert_eq!(
        status(&request(server.public, metadata(ROTATED)).await?)?,
        200
    );
    // A bad HLS/source scope collision rejects everything, including a proposed ACL rollback.
    std::fs::write(files.0.join("hls"), ROTATED)?;
    files.write(&original)?;
    assert!(server.reload.reload().await.is_err());
    assert_eq!(server.reload.generation(), 2);
    assert_eq!(
        status(&request(server.public, "GET /radio HTTP/1.0\r\n\r\n".into()).await?)?,
        403
    );
    std::fs::write(files.0.join("hls"), NEW_HLS)?;
    files.write(&original)?;
    server.reload.reload().await?;
    drop(producer);
    drop(player);
    timeout(Duration::from_secs(3), async {
        loop {
            if server
                .api("GET", "/api/sources/radio", NEW_TOKEN)
                .await?
                .1
                .is_null()
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    assert_eq!(status(&request(server.public,format!("PUT /radio HTTP/1.0\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\n\r\n",basic("source",SECRET))).await?)?,401);
    let _new_producer = source(server.public, ROTATED).await?;
    // Capacity changes reject reload rather than replacing live HLS budgets.
    files.write(&original.replace("[hls]", "[hls]\nmax_uploads=3"))?;
    let error = server
        .reload
        .reload()
        .await
        .err()
        .ok_or("capacity change accepted")?;
    let mut cause: &dyn std::error::Error = &error;
    while !matches!(
        cause.downcast_ref::<Error>(),
        Some(Error::RestartRequired(_))
    ) {
        cause = cause.source().ok_or("restart-required cause lost")?;
    }
    assert!(
        error
            .to_string()
            .contains("previous configuration remains active")
    );
    server.api("POST", "/api/server/drain", NEW_TOKEN).await?;
    files.write(&original)?;
    server.reload.reload().await?;
    assert_eq!(
        server.api("GET", "/api/server", NEW_TOKEN).await?.1["state"],
        "draining"
    );
    server.stop().await
}

async fn upstream(
    listener: TcpListener,
    accepted: tokio::sync::mpsc::UnboundedSender<()>,
    stop: CancellationToken,
) -> Result {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _=stop.cancelled()=>break,
            result=listener.accept()=>{let (mut socket,_)=result?; let accepted=accepted.clone(); connections.spawn(async move {
                let _=head(&mut socket).await?; accepted.send(())?;
                socket.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n").await?;
                loop { if socket.write_all(&AUDIO[..4096]).await.is_err(){break;} sleep(Duration::from_millis(10)).await; } Ok::<(),Box<dyn std::error::Error+Send+Sync>>(())
            });},
            Some(_)=connections.join_next(), if !connections.is_empty()=>{},
        }
    }
    connections.abort_all();
    while connections.join_next().await.is_some() {}
    Ok(())
}
#[tokio::test]
async fn relay_handoff_removal_and_occupied_mount_keep_normal_ownership() -> Result {
    let files = Files::new()?;
    files.write(&config(""))?;
    let server = Harness::start(&files).await?;
    let first = TcpListener::bind("127.0.0.1:0").await?;
    let first_addr = first.local_addr()?;
    let second = TcpListener::bind("127.0.0.1:0").await?;
    let second_addr = second.local_addr()?;
    let (accepted, mut attempts) = tokio::sync::mpsc::unbounded_channel();
    let stop = CancellationToken::new();
    let first_task = tokio::spawn(upstream(first, accepted.clone(), stop.clone()));
    let second_task = tokio::spawn(upstream(second, accepted, stop.clone()));
    let relayed = |address| {
        format!(
            "{}\n[[relays]]\nmount='/radio'\nurl='http://{address}/live'\ninitial_backoff_ms=20\nmax_backoff_ms=20\njitter_percent=0\n",
            config("")
        )
    };
    files.write(&relayed(first_addr))?;
    server.reload.reload().await?;
    timeout(Duration::from_secs(3), attempts.recv())
        .await?
        .ok_or("no relay attempt")?;
    timeout(Duration::from_secs(3), async {
        loop {
            if server.api("GET", "/api/relays/radio", TOKEN).await?.1["state"] == "connected" {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    let first_generation =
        server.api("GET", "/api/sources/radio", TOKEN).await?.1["generation"].clone();
    let mut player = listener(server.public).await?;
    // No-op reload must not reconnect.
    server.reload.reload().await?;
    assert_eq!(
        server.api("GET", "/api/sources/radio", TOKEN).await?.1["generation"],
        first_generation
    );
    assert!(attempts.try_recv().is_err());
    files.write(&relayed(second_addr))?;
    server.reload.reload().await?;
    timeout(Duration::from_secs(3), attempts.recv())
        .await?
        .ok_or("no successor attempt")?;
    let mut tail = Vec::new();
    timeout(Duration::from_secs(3), player.read_to_end(&mut tail)).await??;
    timeout(Duration::from_secs(3), async {
        loop {
            let info = server.api("GET", "/api/sources/radio", TOKEN).await?.1;
            if !info.is_null() && info["generation"] != first_generation {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    files.write(&config(""))?;
    server.reload.reload().await?;
    timeout(Duration::from_secs(3), async {
        loop {
            if server
                .api("GET", "/api/sources/radio", TOKEN)
                .await?
                .1
                .is_null()
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    let _encoder = source(server.public, SECRET).await?;
    let encoder_generation =
        server.api("GET", "/api/sources/radio", TOKEN).await?.1["generation"].clone();
    files.write(&relayed(first_addr).replace(
        &format!("url='http://{first_addr}/live'"),
        &format!("urls=['http://{first_addr}/live','http://{second_addr}/live']"),
    ))?;
    server.reload.reload().await?;
    sleep(Duration::from_millis(100)).await;
    let relay = server.api("GET", "/api/relays/radio", TOKEN).await?.1;
    assert_eq!(relay["last_error"], "local_source_occupied");
    assert_eq!(relay["consecutive_failures"], 0);
    assert!(relay["last_failure"].is_null());
    let metrics = request(server.admin, "GET /metrics HTTP/1.0\r\n\r\n".into()).await?;
    let metrics = String::from_utf8(metrics)?;
    assert!(metrics.contains("relay_failovers_total 0\n"));
    assert!(metrics.contains("relay_upstream_failures_total 0\n"));
    assert_eq!(
        server.api("GET", "/api/sources/radio", TOKEN).await?.1["generation"],
        encoder_generation
    );
    stop.cancel();
    timeout(Duration::from_secs(3), first_task).await???;
    timeout(Duration::from_secs(3), second_task).await???;
    server.stop().await
}

#[cfg(unix)]
struct Daemon(
    std::process::Child,
    Option<std::thread::JoinHandle<std::io::Result<u64>>>,
);
#[cfg(unix)]
impl Daemon {
    fn signal(&mut self, name: &str) -> Result {
        assert!(
            std::process::Command::new("kill")
                .args([name, &self.0.id().to_string()])
                .status()?
                .success()
        );
        Ok(())
    }
    async fn stop(mut self) -> Result {
        self.signal("-TERM")?;
        timeout(Duration::from_secs(3), async {
            loop {
                if let Some(status) = self.0.try_wait()? {
                    assert!(status.success());
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
            Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
        })
        .await??;
        Ok(())
    }
}
#[cfg(unix)]
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        if let Some(collector) = self.1.take() {
            let _ = collector.join();
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn real_sighup_reloads_canonical_path_rejects_bad_file_and_keeps_running() -> Result {
    let files = Files::new()?;
    let public_reservation = std::net::TcpListener::bind("127.0.0.1:0")?;
    let public = public_reservation.local_addr()?;
    let admin_reservation = std::net::TcpListener::bind("127.0.0.1:0")?;
    let admin = admin_reservation.local_addr()?;
    let original = config("")
        .replacen("listen='127.0.0.1:0'", &format!("listen='{public}'"), 1)
        .replacen(
            "admin_listen='127.0.0.1:0'",
            &format!("admin_listen='{admin}'"),
            1,
        );
    files.write(&original)?;
    let link = files.0.join("config-link");
    std::os::unix::fs::symlink(files.path(), &link)?;
    let log_path = files.0.join("daemon.log");
    let log = std::fs::File::create(&log_path)?;
    drop(public_reservation);
    drop(admin_reservation);
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_quikcast"))
        .args(["--config"])
        .arg(&link)
        .env_remove("QUIKCAST_LOG")
        .stdout(std::process::Stdio::piped())
        .stderr(log.try_clone()?)
        .spawn()?;
    let mut stdout = child.stdout.take().ok_or("missing daemon stdout")?;
    let mut log = log;
    let collector = std::thread::spawn(move || std::io::copy(&mut stdout, &mut log));
    let mut daemon = Daemon(child, Some(collector));
    // A fresh daemon verifies the embedded MMDB before binding. Debug builds on
    // shared CI runners can take longer than five seconds; reloads below still
    // have their own short deadlines because they reuse the verified reader.
    timeout(Duration::from_secs(30), async {
        loop {
            if let Some(status) = daemon.0.try_wait()? {
                return Err(format!(
                    "daemon exited: {status}: {}",
                    std::fs::read_to_string(&log_path)?
                )
                .into());
            }
            if let Ok(bytes) = request(admin, "GET /health/ready HTTP/1.0\r\n\r\n".into()).await
                && status(&bytes)? == 200
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await
    .map_err(|_| {
        format!(
            "daemon did not become ready within 30 seconds; logs: {}",
            std::fs::read_to_string(&log_path).unwrap_or_default()
        )
    })??;
    // Retargeting the alias cannot redirect the retained canonical startup path.
    std::fs::remove_file(&link)?;
    std::fs::write(files.0.join("other.toml"), "malformed")?;
    std::os::unix::fs::symlink(files.0.join("other.toml"), &link)?;
    let generation = || async {
        let response = request(
            admin,
            format!("GET /api/server HTTP/1.0\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"),
        )
        .await?;
        Ok::<u64, Box<dyn std::error::Error + Send + Sync>>(
            serde_json::from_slice::<serde_json::Value>(body(&response)?)?["config_generation"]
                .as_u64()
                .ok_or("no generation")?,
        )
    };
    assert_eq!(generation().await?, 1);
    files.write(&original.replace(
        "path='/radio'\nsecret_file='source'",
        "path='/radio'\nsecret_file='source'\n[mounts.access]\nip_deny=['127.0.0.1']",
    ))?;
    daemon.signal("-HUP")?;
    timeout(Duration::from_secs(3), async {
        while generation().await? != 2 {
            sleep(Duration::from_millis(10)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    assert_eq!(
        status(&request(public, "GET /radio HTTP/1.0\r\n\r\n".into()).await?)?,
        403
    );
    files.write("[invalid toml")?;
    daemon.signal("-HUP")?;
    timeout(Duration::from_secs(3), async {
        loop {
            let bytes = request(admin, "GET /metrics HTTP/1.0\r\n\r\n".into()).await?;
            if String::from_utf8_lossy(&bytes).contains("config_reload_failures_total 1\n") {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    assert_eq!(generation().await?, 2);
    assert_eq!(
        status(&request(public, "HEAD /radio HTTP/1.0\r\n\r\n".into()).await?)?,
        403
    );
    files.write(&original)?;
    for _ in 0..12 {
        daemon.signal("-HUP")?;
    }
    timeout(Duration::from_secs(3), async {
        while generation().await? < 3 {
            sleep(Duration::from_millis(10)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    assert_eq!(
        status(&request(public, "HEAD /radio HTTP/1.0\r\n\r\n".into()).await?)?,
        404
    );
    let logs = std::fs::read_to_string(log_path)?;
    assert!(!logs.contains(SECRET));
    assert!(!logs.contains(TOKEN));
    assert!(!logs.contains("[invalid toml"));
    assert_eq!(logs.matches("configuration reload rejected").count(), 1);
    assert!(logs.contains("previous configuration remains active"));
    assert!(logs.contains("failed to parse configuration"));
    assert!(logs.contains("line 1"));
    assert!(logs.contains("column"));
    assert!(logs.contains("expected"));
    daemon.stop().await
}

#[tokio::test]
async fn proxy_reload_changes_new_admissions_without_reinterpreting_recorded_identity() -> Result {
    let files = Files::new()?;
    let original = config("[access]\nip_allow=['198.51.100.20']").replace(
        "path='/radio'\nsecret_file='source'",
        "path='/radio'\nsecret_file='source'\n[mounts.source_access]\nip_allow=['198.51.100.20']",
    );
    files.write(&original)?;
    let server = Harness::start(&files).await?;
    let put = format!(
        "PUT /radio HTTP/1.0\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\nX-Forwarded-For: 198.51.100.20\r\n\r\n",
        basic("source", SECRET)
    );
    assert_eq!(status(&request(server.public, put.clone()).await?)?, 403);
    files.write(&format!("{original}\n[trusted_proxies]\nips=['127.0.0.1']"))?;
    server.reload.reload().await?;
    let mut producer = TcpStream::connect(server.public).await?;
    producer.write_all(put.as_bytes()).await?;
    assert_eq!(status(&head(&mut producer).await?)?, 200);
    let mut player = TcpStream::connect(server.public).await?;
    player
        .write_all(b"GET /radio HTTP/1.0\r\nX-Forwarded-For: 198.51.100.20\r\n\r\n")
        .await?;
    assert_eq!(status(&head(&mut player).await?)?, 200);
    files.write(&original)?;
    server.reload.reload().await?;
    let (_, source) = server.api("GET", "/api/sources/radio", TOKEN).await?;
    assert_eq!(source["generation"], 1);
    assert_eq!(source["connection"]["client_ip"], "198.51.100.20");
    let (code, listeners) = server
        .api("GET", "/api/listeners?mount=%2Fradio", TOKEN)
        .await?;
    assert_eq!(code, 200);
    assert_eq!(
        listeners["items"][0]["connection"]["client_ip"],
        "198.51.100.20"
    );
    producer.write_all(&AUDIO[..4096]).await?;
    let mut bytes = [0; 4096];
    timeout(Duration::from_secs(3), player.read_exact(&mut bytes)).await??;
    assert_eq!(bytes, AUDIO[..4096]);
    assert_eq!(
        status(
            &request(
                server.public,
                "HEAD /radio HTTP/1.0\r\nX-Forwarded-For: 198.51.100.20\r\n\r\n".into()
            )
            .await?
        )?,
        403
    );
    server.stop().await
}

#[tokio::test]
async fn reload_adds_and_removes_a_throttle_exemption_for_a_blocked_client() -> Result {
    const WRONG: &str = "wrong-management-token-0123456789abcdef";
    let files = Files::new()?;
    let with = |list: &str| {
        config("").replace(
            "[management]\n",
            &format!("[management]\nallow_remote=true\nthrottle_exempt_ips=[{list}]\n"),
        )
    };
    files.write(&with(""))?;
    let server = Harness::start(&files).await?;
    let status =
        async |token: &str| -> Result<u16> { Ok(server.api("GET", "/api/server", token).await?.0) };
    for _ in 0..10 {
        assert_eq!(status(WRONG).await?, 401);
    }
    assert_eq!(status(TOKEN).await?, 429);
    // An invalid list is refused and leaves the client blocked.
    files.write(&with("'127.0.0.1/33'"))?;
    assert!(server.reload.reload().await.is_err());
    assert_eq!(status(TOKEN).await?, 429);
    // Adding the exemption releases the blocked client at once.
    files.write(&with("'127.0.0.1'"))?;
    server.reload.reload().await?;
    for _ in 0..12 {
        assert_eq!(status(WRONG).await?, 401);
    }
    assert_eq!(status(TOKEN).await?, 200);
    // Removing it restores the limit.
    files.write(&with(""))?;
    server.reload.reload().await?;
    for _ in 0..10 {
        assert_eq!(status(WRONG).await?, 401);
    }
    assert_eq!(status(TOKEN).await?, 429);
    server.stop().await
}

#[tokio::test]
async fn failover_reload_invalid_append_remove_and_secret_rotation_are_atomic() -> Result {
    let files = Files::new()?;
    let a = TcpListener::bind("127.0.0.1:0").await?;
    let a_addr = a.local_addr()?;
    let b = TcpListener::bind("127.0.0.1:0").await?;
    let b_addr = b.local_addr()?;
    let (accepted, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let a_stop = CancellationToken::new();
    let b_stop = CancellationToken::new();
    let a_task = tokio::spawn(upstream(a, accepted.clone(), a_stop.clone()));
    let b_task = tokio::spawn(upstream(b, accepted, b_stop.clone()));
    let relay = |urls: &[SocketAddr]| {
        format!(
            "{}\n[[relays]]\nmount='/radio'\nurls=[{}]\n",
            config(""),
            urls.iter()
                .map(|a| format!("'http://{a}/stream'"))
                .collect::<Vec<_>>()
                .join(",")
        )
    };
    files.write(&relay(&[a_addr, b_addr]))?;
    let server = Harness::start(&files).await?;
    timeout(Duration::from_secs(3), requests.recv())
        .await?
        .ok_or("no A")?;
    a_stop.cancel();
    timeout(Duration::from_secs(3), a_task).await???;
    timeout(Duration::from_secs(3), requests.recv())
        .await?
        .ok_or("no B")?;
    let server_ref = &server;
    let state = move |index| async move {
        timeout(Duration::from_secs(3), async {
            loop {
                let info = server_ref.api("GET", "/api/relays/radio", TOKEN).await?.1;
                if info["state"] == "connected" && info["current_upstream_index"] == index {
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(info);
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?
    };
    let backup = state(1).await?;
    files.write(&relay(&[a_addr, b_addr, b_addr]))?;
    assert!(server.reload.reload().await.is_err());
    assert_eq!(server.reload.generation(), 1);
    assert_eq!(state(1).await?["generation"], backup["generation"]);
    files.write(&relay(&[a_addr, b_addr]))?;
    server.reload.reload().await?;
    assert_eq!(state(1).await?["generation"], backup["generation"]);
    assert!(requests.try_recv().is_err());
    // This immutable-worker architecture deliberately restarts ANY changed list.
    let c = TcpListener::bind("127.0.0.1:0").await?;
    let c_addr = c.local_addr()?;
    let (c_accepted, mut c_requests) = tokio::sync::mpsc::unbounded_channel();
    let c_stop = CancellationToken::new();
    let c_task = tokio::spawn(upstream(c, c_accepted, c_stop.clone()));
    files.write(&relay(&[a_addr, b_addr, c_addr]))?;
    server.reload.reload().await?;
    timeout(Duration::from_secs(3), requests.recv())
        .await?
        .ok_or("no replacement B")?;
    assert_ne!(state(1).await?["generation"], backup["generation"]);
    files.write(&relay(&[a_addr, c_addr]))?;
    server.reload.reload().await?;
    timeout(Duration::from_secs(3), c_requests.recv())
        .await?
        .ok_or("no C")?;
    let current = state(1).await?;
    // Add credentials for C from a relative file, then rotate that unchanged file path.
    std::fs::write(files.0.join("remote"), "old-remote-password")?;
    let authenticated = format!(
        "{}\nusername='remote'\nsecret_file='remote'",
        relay(&[a_addr, c_addr])
    );
    files.write(&authenticated)?;
    server.reload.reload().await?;
    timeout(Duration::from_secs(3), c_requests.recv())
        .await?
        .ok_or("no credential reconnect")?;
    let with_auth = state(1).await?;
    assert_ne!(with_auth["generation"], current["generation"]);
    std::fs::write(files.0.join("remote"), "new-remote-password")?;
    server.reload.reload().await?;
    timeout(Duration::from_secs(3), c_requests.recv())
        .await?
        .ok_or("no rotated reconnect")?;
    assert_ne!(state(1).await?["generation"], with_auth["generation"]);
    b_stop.cancel();
    c_stop.cancel();
    timeout(Duration::from_secs(3), b_task).await???;
    timeout(Duration::from_secs(3), c_task).await???;
    server.stop().await
}

#[path = "support/signed.rs"]
mod signed;
#[tokio::test]
async fn signed_secret_same_path_rotation_and_failed_reload_preserve_live_sessions() -> Result {
    let files = Files::new()?;
    let key = signed::KeyFile::new()?;
    std::fs::copy(&key.0, files.0.join("listener"))?;
    let original = config("[hls]\nsecret_file='hls'\n[hls.listener_auth.\"/hls/private\"]\ntype='signed_url'\nsecret_file='listener'\nmax_ttl_seconds=100").replace("path='/radio'\nsecret_file='source'","path='/radio'\nsecret_file='source'\n[mounts.listener_auth]\ntype='signed_url'\nsecret_file='listener'\nmax_ttl_seconds=100");
    files.write(&original)?;
    let server = Harness::start(&files).await?;
    let mut producer = source(server.public, SECRET).await?;
    let expires = signed::now()? + 30;
    let a = signed::query(signed::KEY, "/radio", expires)?;
    let mut player = TcpStream::connect(server.public).await?;
    player
        .write_all(format!("GET /radio?{a} HTTP/1.0\r\n\r\n").as_bytes())
        .await?;
    assert_eq!(status(&head(&mut player).await?)?, 200);
    let rotated = b"rotated-signing-key-0123456789abcdef";
    std::fs::write(files.0.join("listener"), rotated)?;
    assert_eq!(server.reload.reload().await?, 2);
    let b = signed::query(rotated, "/radio", expires)?;
    for (query, expected) in [(&a, 403), (&b, 200)] {
        let reply = request(
            server.public,
            format!("HEAD /radio?{query} HTTP/1.0\r\n\r\n"),
        )
        .await?;
        assert_eq!(status(&reply)?, expected);
    }
    let hls_a = signed::query(signed::KEY, "/hls/private", expires)?;
    let hls_b = signed::query(rotated, "/hls/private", expires)?;
    for (query, expected) in [(&hls_a, 403), (&hls_b, 404)] {
        assert_eq!(
            status(
                &request(
                    server.public,
                    format!("GET /hls/private/audio/index.m3u8?{query} HTTP/1.0\r\n\r\n")
                )
                .await?
            )?,
            expected
        );
    }
    for invalid in [Vec::new(), vec![b'x'; 31], vec![b'x'; 4097]] {
        std::fs::write(files.0.join("listener"), invalid)?;
        assert!(server.reload.reload().await.is_err());
        assert_eq!(server.reload.generation(), 2);
        assert_eq!(
            status(&request(server.public, format!("HEAD /radio?{b} HTTP/1.0\r\n\r\n")).await?)?,
            200
        );
    }
    std::fs::remove_file(files.0.join("listener"))?;
    assert!(server.reload.reload().await.is_err());
    producer.write_all(&AUDIO[..4096]).await?;
    let mut audio = [0; 4096];
    timeout(Duration::from_secs(2), player.read_exact(&mut audio)).await??;
    assert_eq!(&audio, &AUDIO[..4096]);
    let info = server.api("GET", "/api/mounts/radio", TOKEN).await?;
    assert_eq!(info.1["listener_auth"]["type"], "signed_url");
    assert_eq!(info.1["listener_auth"]["max_ttl_seconds"], 100);
    assert!(!serde_json::to_string(&info.1)?.contains("secret_file"));
    drop(player);
    drop(producer);
    server.stop().await
}
