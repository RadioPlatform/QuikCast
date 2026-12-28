use quikcast::{
    config::{Config, MountConfig, UiConfig, UiMode},
    server::Server,
};
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const PASSWORD: &str = "operator-secret-0123456789";
const AUDIO: &[u8] = include_bytes!("../fixtures/audio/tone.mp3");
struct File(PathBuf);
impl File {
    fn new() -> Result<Self> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let path = std::env::temp_dir().join(format!("quikcast-ui-{}", u64::from_le_bytes(id)));
        std::fs::write(&path, PASSWORD)?;
        Ok(Self(path))
    }
}
impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn config(ui: UiConfig) -> Config {
    Config {
        listen: ([127, 0, 0, 1], 0).into(),
        admin_listen: ([127, 0, 0, 1], 0).into(),
        ui,
        mounts: vec![MountConfig {
            path: "/radio".into(),
            username: "source".into(),
            secret: Some("source-secret-0123456789".into()),
            secret_file: None,
            fallback: None,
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
        }],
        ..Config::default()
    }
}
struct Response {
    status: u16,
    headers: String,
    body: String,
}
async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &str,
    body: &str,
) -> Result<Response> {
    let mut stream = TcpStream::connect(addr).await?;
    stream.write_all(format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await?;
    let mut bytes = Vec::new();
    timeout(Duration::from_secs(10), stream.read_to_end(&mut bytes)).await??;
    // Fonts are not text; what these tests read of them is only the headers.
    let text = String::from_utf8_lossy(&bytes);
    let (headers, body) = text.split_once("\r\n\r\n").ok_or("response")?;
    Ok(Response {
        status: headers.split_whitespace().nth(1).ok_or("status")?.parse()?,
        headers: headers.into(),
        body: body.into(),
    })
}
async fn login(addr: SocketAddr, password: &str) -> Result<Response> {
    request(
        addr,
        "POST",
        "/console/login",
        "X-Quikcast-UI: 1\r\nContent-Type: application/json\r\n",
        &serde_json::json!({"username":"admin","password":password}).to_string(),
    )
    .await
}
fn cookie(r: &Response) -> Result<String> {
    Ok(r.headers
        .lines()
        .find_map(|l| l.strip_prefix("set-cookie: "))
        .ok_or("cookie")?
        .split(';')
        .next()
        .ok_or("cookie value")?
        .to_owned())
}

async fn admission_counts(admin: SocketAddr, token: &str) -> Result<(u64, u64)> {
    let response = request(
        admin,
        "GET",
        "/api/stats",
        &format!("Authorization: Bearer {token}\r\n"),
        "",
    )
    .await?;
    assert_eq!(response.status, 200);
    let stats: serde_json::Value = serde_json::from_str(&response.body)?;
    Ok((
        stats["active_connections"].as_u64().ok_or("connections")?,
        stats["active_handshakes"].as_u64().ok_or("handshakes")?,
    ))
}

#[tokio::test]
async fn administrative_admission_survives_public_handshake_and_connection_saturation() -> Result {
    let password = File::new()?;
    let mut c = config(UiConfig {
        enabled: true,
        username: "admin".into(),
        password_file: Some(password.0.clone()),
        ..UiConfig::default()
    });
    c.limits.max_connections = 4;
    c.limits.max_handshakes = 4;
    c.limits.max_listeners = 2;
    c.limits.listeners_per_mount = 2;
    let token = "management-token-for-admission-regression";
    c.management = Some(quikcast::config::ManagementConfig {
        token: Some(token.into()),
        token_file: None,
        ..Default::default()
    });
    let server = Server::new(c)?.bind().await?;
    let addr = server.address()?;
    let admin = server.admin_address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    for handshake in [true, false] {
        let mut held = Vec::new();
        for _ in 0..4 {
            let mut socket = TcpStream::connect(addr).await?;
            let headers = if handshake {
                "GET /console HTTP/1.1\r\nHost: localhost\r\n"
            } else {
                "POST /console/login HTTP/1.1\r\nHost: localhost\r\nX-Quikcast-UI: 1\r\nContent-Type: application/json\r\nContent-Length: 2048\r\n\r\n"
            };
            socket.write_all(headers.as_bytes()).await?;
            held.push(socket);
        }
        timeout(Duration::from_secs(2), async {
            loop {
                // The stats request itself holds one administrative connection.
                if admission_counts(admin, token).await? == (5, if handshake { 4 } else { 0 }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .await??;
        assert_eq!(
            request(admin, "GET", "/health/live", "", "").await?.status,
            200
        );
        assert_eq!(
            request(
                admin,
                "GET",
                "/api/server",
                &format!("Authorization: Bearer {token}\r\n"),
                ""
            )
            .await?
            .status,
            200
        );
        drop(held);
        timeout(Duration::from_secs(2), async {
            while admission_counts(admin, token).await? != (1, 0) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .await??;
    }
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}

#[tokio::test]
async fn pages_learn_whether_they_came_from_the_streaming_listener() -> Result {
    let password = File::new()?;
    let c = config(UiConfig {
        enabled: true,
        mode: UiMode::Both,
        username: "admin".into(),
        password_file: Some(password.0.clone()),
        ..UiConfig::default()
    });
    let server = Server::new(c)?.bind().await?;
    let addr = server.address()?;
    let admin = server.admin_address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    for (listener, public) in [(addr, true), (admin, false)] {
        let auth = format!("Cookie: {}\r\n", cookie(&login(listener, PASSWORD).await?)?);
        for (path, headers) in [("/console/status", ""), ("/console/session", auth.as_str())] {
            let r = request(listener, "GET", path, headers, "").await?;
            assert_eq!(r.status, 200, "{path}");
            let body: serde_json::Value = serde_json::from_str(&r.body)?;
            assert_eq!(body["public_listener"], public, "{path}");
        }
    }
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}

#[tokio::test]
async fn login_rate_limits_use_trusted_client_identity_without_global_lockout() -> Result {
    let password = File::new()?;
    for trusted in [false, true] {
        let mut c = config(UiConfig {
            enabled: true,
            username: "admin".into(),
            password_file: Some(password.0.clone()),
            ..UiConfig::default()
        });
        if trusted {
            c.trusted_proxies.ips = vec!["127.0.0.1".into()];
        }
        let server = Server::new(c)?.bind().await?;
        let addr = server.address()?;
        let stop = server.shutdown_token();
        let task = tokio::spawn(server.run());
        let body = serde_json::json!({"username":"admin","password":"wrong"}).to_string();
        let attacker =
            "X-Quikcast-UI: 1\r\nContent-Type: application/json\r\nX-Forwarded-For: 192.0.2.1\r\n";
        for _ in 0..5 {
            assert_eq!(
                request(addr, "POST", "/console/login", attacker, &body)
                    .await?
                    .status,
                401
            );
        }
        assert_eq!(
            request(addr, "POST", "/console/login", attacker, &body)
                .await?
                .status,
            429
        );
        let body = serde_json::json!({"username":"admin","password":PASSWORD}).to_string();
        let operator =
            "X-Quikcast-UI: 1\r\nContent-Type: application/json\r\nX-Forwarded-For: 192.0.2.2\r\n";
        assert_eq!(
            request(addr, "POST", "/console/login", operator, &body)
                .await?
                .status,
            if trusted { 204 } else { 429 }
        );
        stop.cancel();
        timeout(Duration::from_secs(3), task).await???;
    }
    Ok(())
}

#[tokio::test]
async fn slow_login_bodies_are_bounded_and_release_capacity_on_disconnect() -> Result {
    let password = File::new()?;
    let mut c = config(UiConfig {
        enabled: true,
        username: "admin".into(),
        password_file: Some(password.0.clone()),
        ..UiConfig::default()
    });
    c.trusted_proxies.ips = vec!["127.0.0.1".into()];
    let token = "management-token-for-login-body-regression";
    c.management = Some(quikcast::config::ManagementConfig {
        token: Some(token.into()),
        token_file: None,
        ..Default::default()
    });
    let server = Server::new(c)?.bind().await?;
    let addr = server.address()?;
    let admin = server.admin_address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    let mut held = Vec::new();
    for client in 1..=32 {
        let mut socket = TcpStream::connect(addr).await?;
        socket.write_all(format!("POST /console/login HTTP/1.1\r\nHost: localhost\r\nX-Quikcast-UI: 1\r\nContent-Type: application/json\r\nX-Forwarded-For: 192.0.2.{client}\r\nContent-Length: 2048\r\n\r\n").as_bytes()).await?;
        // Yield to the server and verify that this incomplete body has no early response.
        let mut probe = [0u8; 1];
        assert!(
            timeout(Duration::from_millis(10), socket.read(&mut probe))
                .await
                .is_err()
        );
        held.push(socket);
    }
    let headers =
        "X-Quikcast-UI: 1\r\nContent-Type: application/json\r\nX-Forwarded-For: 192.0.2.100\r\n";
    let body = serde_json::json!({"username":"admin","password":PASSWORD}).to_string();
    assert_eq!(
        request(addr, "POST", "/console/login", headers, &body)
            .await?
            .status,
        503
    );
    drop(held);
    timeout(Duration::from_secs(2), async {
        while admission_counts(admin, token).await? != (1, 0) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    assert_eq!(
        request(addr, "POST", "/console/login", headers, &body)
            .await?
            .status,
        204
    );
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}

#[tokio::test]
async fn disabled_routes_and_public_allowlist_assets_and_management_boundary() -> Result {
    for enabled in [false, true] {
        let server = Server::new(config(UiConfig {
            enabled,
            mode: UiMode::Public,
            public_mounts: Some(vec!["/radio".into()]),
            ..UiConfig::default()
        }))?
        .bind()
        .await?;
        let addr = server.address()?;
        let admin = server.admin_address()?;
        let stop = server.shutdown_token();
        let task = tokio::spawn(server.run());
        // The status page answers at the root; the console does not exist here.
        for path in [
            "/",
            "/console/status",
            "/console/style.css",
            "/console/app.js",
        ] {
            let r = request(addr, "GET", path, "", "").await?;
            assert_eq!(r.status, if enabled { 200 } else { 404 }, "{path}");
            if enabled {
                // Pages and status are never kept; assets are kept but always rechecked.
                let asset = path.ends_with(".css") || path.ends_with(".js");
                let cache = if asset { "no-cache" } else { "no-store" };
                assert!(r.headers.contains(&format!("cache-control: {cache}")));
                assert!(r.headers.contains("content-security-policy:"));
            }
        }
        let console = request(addr, "GET", "/console", "", "").await?;
        assert_eq!(console.status, if enabled { 308 } else { 404 });
        if enabled {
            assert!(console.headers.contains("location: /"));
        }
        // The old address sends bookmarks and widgets to the new one.
        let old = request(addr, "GET", "/ui/status", "", "").await?;
        assert_eq!(old.status, if enabled { 308 } else { 404 });
        if enabled {
            assert!(old.headers.contains("location: /console/status"));
        }
        for path in ["/console/login", "/console/logout"] {
            assert_eq!(request(addr, "POST", path, "", "").await?.status, 404);
        }
        assert_ne!(
            request(addr, "GET", "/api/server", "", "").await?.status,
            200
        );
        assert_eq!(
            request(admin, "GET", "/api/server", "", "").await?.status,
            401
        );
        if enabled {
            let r = request(addr, "GET", "/console/status", "", "").await?;
            let json: serde_json::Value = serde_json::from_str(&r.body)?;
            let mut keys = json
                .as_object()
                .ok_or("object")?
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            keys.sort();
            assert_eq!(
                keys,
                vec![
                    "active_sources",
                    "hls_available",
                    "listen_port",
                    "listeners",
                    "mounts",
                    "public_listener",
                    "public_url",
                    "state",
                    "tls",
                    "uptime_ms",
                    "version"
                ]
            );
            assert_eq!(json["mounts"][0]["mount"], "/radio");
            let mut keys = json["mounts"][0]
                .as_object()
                .ok_or("mount")?
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            keys.sort();
            assert_eq!(
                keys,
                vec![
                    "available",
                    "bitrate_kbps",
                    "codec",
                    "content_type",
                    "listeners",
                    "mount",
                    "name",
                    "title"
                ]
            );
            for forbidden in [
                "connection",
                "127.0.0.1",
                "user_agent",
                "listener_auth",
                "source_access",
                "generation",
                "secret",
                "upstream",
                "denials",
                "/api/",
                "signing",
            ] {
                assert!(!r.body.contains(forbidden), "{forbidden}");
            }
            for (path, mime) in [
                ("/", "text/html"),
                ("/console/app.js", "text/javascript"),
                ("/console/style.css", "text/css"),
                ("/console/geist.woff2", "font/woff2"),
                ("/console/geist-mono.woff2", "font/woff2"),
            ] {
                assert!(
                    request(addr, "GET", path, "", "")
                        .await?
                        .headers
                        .contains(mime)
                );
            }
            let first = request(addr, "GET", "/console/app.js", "", "").await?;
            let etag = first
                .headers
                .lines()
                .find_map(|line| line.strip_prefix("etag: "))
                .ok_or("etag")?;
            for (known, status) in [(etag, 304), ("\"old\"", 200)] {
                let again = request(
                    addr,
                    "GET",
                    "/console/app.js",
                    &format!("If-None-Match: {known}\r\n"),
                    "",
                )
                .await?;
                assert_eq!(again.status, status);
                assert_eq!(again.body.is_empty(), status == 304);
            }
        }
        stop.cancel();
        timeout(Duration::from_secs(3), task).await???;
    }
    Ok(())
}
#[tokio::test]
async fn both_mode_serves_the_status_page_and_the_console_together() -> Result {
    let file = File::new()?;
    let server = Server::new(config(UiConfig {
        enabled: true,
        mode: UiMode::Both,
        username: "admin".into(),
        password_file: Some(file.0.clone()),
        public_mounts: Some(vec!["/radio".into()]),
        ..UiConfig::default()
    }))?
    .bind()
    .await?;
    let addr = server.address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    // Anyone sees the status page at the root, with no sign-in.
    let root = request(addr, "GET", "/", "", "").await?;
    assert_eq!(root.status, 200);
    assert!(root.body.contains("data-mode=\"public\""));
    assert_eq!(
        request(addr, "GET", "/console/status", "", "")
            .await?
            .status,
        200
    );
    // The console is still behind its sign-in.
    assert!(
        request(addr, "GET", "/console", "", "")
            .await?
            .body
            .contains("<h1>Sign in</h1>")
    );
    assert_eq!(
        request(addr, "GET", "/console/api/server", "", "")
            .await?
            .status,
        401
    );
    let auth = format!("Cookie: {}\r\n", cookie(&login(addr, PASSWORD).await?)?);
    assert_eq!(
        request(addr, "GET", "/console/api/server", &auth, "")
            .await?
            .status,
        200
    );
    assert!(
        request(addr, "GET", "/console", &auth, "")
            .await?
            .body
            .contains("data-mode=\"private\"")
    );
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}
#[tokio::test]
async fn private_login_cookie_csrf_actions_and_logout() -> Result {
    let file = File::new()?;
    let server = Server::new(config(UiConfig {
        enabled: true,
        username: "admin".into(),
        password_file: Some(file.0.clone()),
        ..UiConfig::default()
    }))?
    .bind()
    .await?;
    let addr = server.address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    assert!(
        request(addr, "GET", "/console", "", "")
            .await?
            .body
            .contains("<h1>Sign in</h1>")
    );
    assert_eq!(login(addr, "wrong").await?.status, 401);
    assert_eq!(
        request(
            addr,
            "POST",
            "/console/login",
            "Content-Type: application/json\r\n",
            "{}"
        )
        .await?
        .status,
        403
    );
    assert_eq!(
        request(
            addr,
            "POST",
            "/console/login",
            "X-Quikcast-UI: 1\r\nSec-Fetch-Site: cross-site\r\nContent-Type: application/json\r\n",
            "{}"
        )
        .await?
        .status,
        403
    );
    let r = login(addr, PASSWORD).await?;
    assert_eq!(r.status, 204);
    for flag in [
        "HttpOnly",
        "SameSite=Strict",
        "Secure",
        "Max-Age=3600",
        "Path=/console",
    ] {
        assert!(r.headers.contains(flag));
    }
    assert_eq!(
        request(addr, "GET", "/console/status", "", "")
            .await?
            .status,
        200
    );
    let cookie = cookie(&r)?;
    let auth = format!("Cookie: {cookie}\r\n");
    assert!(
        request(addr, "GET", "/console", &auth, "")
            .await?
            .body
            .contains("data-mode=\"private\"")
    );
    let r = request(addr, "GET", "/console/session", &auth, "").await?;
    let session = serde_json::from_str::<serde_json::Value>(&r.body)?;
    let token = session["csrf"].as_str().ok_or("csrf")?.to_owned();
    // Facts the console needs to build listen links and the test player.
    assert_eq!(session["public_url"], serde_json::Value::Null);
    assert_eq!(session["tls"], false);
    assert!(session["listen_port"].as_u64().is_some());
    // Audio playback is allowed for the signed-in console only.
    let console = request(addr, "GET", "/console", &auth, "").await?;
    assert!(console.headers.contains("media-src http: https:"));
    let login_page = request(addr, "GET", "/console", "", "").await?;
    assert!(!login_page.headers.contains("media-src"));
    for path in [
        "/console/api/server",
        "/console/api/stats",
        "/console/api/mounts",
        "/console/api/relays",
        "/console/api/listeners?mount=%2Fradio",
        "/console/api/history?minutes=5",
        "/console/api/history?mount=%2Fradio&minutes=60",
    ] {
        let r = request(addr, "GET", path, &auth, "").await?;
        assert_eq!(r.status, 200);
        assert!(!r.body.contains(PASSWORD));
    }
    assert_eq!(
        request(addr, "POST", "/console/api/server/drain", &auth, "")
            .await?
            .status,
        403
    );
    let protected = format!("{auth}X-Quikcast-UI: 1\r\nX-CSRF-Token: {token}\r\n");
    assert_eq!(
        request(
            addr,
            "POST",
            "/console/api/server/drain",
            &format!("{protected}Sec-Fetch-Site: cross-site\r\n"),
            ""
        )
        .await?
        .status,
        403
    );
    let r = request(addr, "POST", "/console/api/server/drain", &protected, "").await?;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("draining"));
    assert_eq!(
        request(addr, "POST", "/console/logout", &protected, "")
            .await?
            .status,
        204
    );
    assert_eq!(
        request(addr, "GET", "/console/api/server", &auth, "")
            .await?
            .status,
        401
    );
    assert!(
        request(addr, "GET", "/console", "", "")
            .await?
            .body
            .contains("<h1>Sign in</h1>")
    );
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}
#[test]
fn invalid_private_credentials_reject_startup() -> Result {
    let file = File::new()?;
    let valid = UiConfig {
        enabled: true,
        username: "admin".into(),
        password_file: Some(file.0.clone()),
        ..UiConfig::default()
    };
    for username in ["".to_string(), "x".repeat(65), "bad user".into()] {
        let mut ui = valid.clone();
        ui.username = username;
        assert!(Server::new(config(ui)).is_err());
    }
    for path in [
        None,
        Some(file.0.with_extension("missing")),
        Some(std::env::temp_dir()),
    ] {
        let mut ui = valid.clone();
        ui.password_file = path;
        assert!(Server::new(config(ui)).is_err());
    }
    for bytes in [
        b"".to_vec(),
        b"\r\n".to_vec(),
        vec![b'x'; 513],
        vec![b'x'; 600],
        vec![0xff],
        b"x".to_vec(),
        b"short".to_vec(),
        vec![b'x'; 32],
        b"passwordpassword".to_vec(),
    ] {
        std::fs::write(&file.0, bytes)?;
        assert!(Server::new(config(valid.clone())).is_err());
    }
    std::fs::write(&file.0, "valid-long-passphrase\r\n")?;
    assert!(Server::new(config(valid)).is_ok());
    Ok(())
}
#[tokio::test]
async fn atomic_reload_rotation_failed_secret_mode_and_enablement() -> Result {
    let password = File::new()?;
    let cfg = File::new()?;
    let write = |mode: &str, enabled: bool| -> Result {
        std::fs::write(
            &cfg.0,
            format!(
                "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n[ui]\nenabled={enabled}\nmode='{mode}'\nusername='admin'\npassword_file='{}'\n[[mounts]]\npath='/radio'\nsecret='source-secret-0123456789'\n",
                password.0.display()
            ),
        )?;
        Ok(())
    };
    write("private", true)?;
    let server = Server::from_path(&cfg.0)?.bind().await?;
    let addr = server.address()?;
    let reload = server.reload_handle();
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    let auth = format!("Cookie: {}\r\n", cookie(&login(addr, PASSWORD).await?)?);
    reload.reload().await?;
    assert_eq!(
        request(addr, "GET", "/console/api/server", &auth, "")
            .await?
            .status,
        200
    );
    std::fs::write(&password.0, "")?;
    assert!(reload.reload().await.is_err());
    assert_eq!(
        request(addr, "GET", "/console/api/server", &auth, "")
            .await?
            .status,
        200
    );
    std::fs::write(&password.0, "rotated-operator-secret")?;
    reload.reload().await?;
    assert_eq!(
        request(addr, "GET", "/console/api/server", &auth, "")
            .await?
            .status,
        401
    );
    assert_eq!(login(addr, PASSWORD).await?.status, 401);
    assert_eq!(login(addr, "rotated-operator-secret").await?.status, 204);
    write("public", true)?;
    reload.reload().await?;
    assert!(
        request(addr, "GET", "/", "", "")
            .await?
            .body
            .contains("data-mode=\"public\"")
    );
    assert_eq!(
        request(addr, "GET", "/console/api/server", &auth, "")
            .await?
            .status,
        404
    );
    write("private", true)?;
    reload.reload().await?;
    assert_eq!(
        request(addr, "GET", "/console/api/server", &auth, "")
            .await?
            .status,
        401
    );
    write("private", false)?;
    reload.reload().await?;
    for path in [
        "/",
        "/console",
        "/console/login",
        "/console/logout",
        "/console/status",
        "/console/app.js",
    ] {
        assert_eq!(request(addr, "GET", path, &auth, "").await?.status, 404);
    }
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}
#[tokio::test]
async fn ui_traffic_does_not_interrupt_streaming_and_source_listener_controls_reuse_lifecycle()
-> Result {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let file = File::new()?;
    let mut cfg = config(UiConfig {
        enabled: true,
        username: "admin".into(),
        password_file: Some(file.0.clone()),
        ..UiConfig::default()
    });
    cfg.limits.join_bytes = 0;
    let server = Server::new(cfg)?.bind().await?;
    let addr = server.address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    let cookie = cookie(&login(addr, PASSWORD).await?)?;
    let auth = format!("Cookie: {cookie}\r\n");
    let r = request(addr, "GET", "/console/session", &auth, "").await?;
    let token = serde_json::from_str::<serde_json::Value>(&r.body)?["csrf"]
        .as_str()
        .ok_or("csrf")?
        .to_owned();
    let protected = format!("{auth}X-Quikcast-UI: 1\r\nX-CSRF-Token: {token}\r\n");
    let mut source = TcpStream::connect(addr).await?;
    source.write_all(format!("SOURCE /radio HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {}\r\nContent-Type: audio/mpeg\r\n\r\n",STANDARD.encode("source:source-secret-0123456789")).as_bytes()).await?;
    source.write_all(AUDIO).await?;
    let mut listener = TcpStream::connect(addr).await?;
    listener
        .write_all(b"GET /radio HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let mut received = vec![0; 1024];
    let n = timeout(Duration::from_secs(3), listener.read(&mut received)).await??;
    assert!(n > 0);
    for _ in 0..5 {
        source.write_all(AUDIO).await?;
        assert_eq!(
            request(addr, "GET", "/console/api/stats", &auth, "")
                .await?
                .status,
            200
        );
    }
    let n = timeout(Duration::from_secs(3), listener.read(&mut received)).await??;
    assert!(n > 0);
    let r = request(
        addr,
        "GET",
        "/console/api/listeners?mount=%2Fradio",
        &auth,
        "",
    )
    .await?;
    let j: serde_json::Value = serde_json::from_str(&r.body)?;
    let id = j["items"][0]["id"].as_str().ok_or("listener id")?;
    assert_eq!(
        request(
            addr,
            "DELETE",
            &format!("/console/api/listeners/{id}"),
            &protected,
            ""
        )
        .await?
        .status,
        204
    );
    let r = request(addr, "GET", "/console/api/mounts/radio", &auth, "").await?;
    let j: serde_json::Value = serde_json::from_str(&r.body)?;
    let generation = j["source"]["generation"].as_u64().ok_or("generation")?;
    assert_eq!(
        request(
            addr,
            "DELETE",
            &format!("/console/api/sources/radio?generation={}", generation + 1),
            &protected,
            ""
        )
        .await?
        .status,
        409
    );
    assert_eq!(
        request(
            addr,
            "DELETE",
            &format!("/console/api/sources/radio?generation={generation}"),
            &protected,
            ""
        )
        .await?
        .status,
        204
    );
    drop(source);
    drop(listener);
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}

#[tokio::test]
async fn relay_reconnect_uses_existing_revision_checked_command() -> Result {
    let file = File::new()?;
    let mut cfg = config(UiConfig {
        enabled: true,
        username: "admin".into(),
        password_file: Some(file.0.clone()),
        ..UiConfig::default()
    });
    cfg.relays.push(quikcast::config::RelayConfig {
        mount: "/radio".into(),
        url: Some("http://127.0.0.1:1/upstream?secret-query".into()),
        enabled: false,
        ..Default::default()
    });
    let server = Server::new(cfg)?.bind().await?;
    let addr = server.address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    let auth = format!("Cookie: {}\r\n", cookie(&login(addr, PASSWORD).await?)?);
    let session = request(addr, "GET", "/console/session", &auth, "").await?;
    let token = serde_json::from_str::<serde_json::Value>(&session.body)?["csrf"]
        .as_str()
        .ok_or("csrf")?
        .to_owned();
    let protected = format!("{auth}X-Quikcast-UI: 1\r\nX-CSRF-Token: {token}\r\n");
    let reply = request(addr, "GET", "/console/api/relays", &auth, "").await?;
    assert!(!reply.body.contains("secret-query"));
    let relay: serde_json::Value = serde_json::from_str(&reply.body)?;
    assert_eq!(relay[0]["desired_running"], false);
    let revision = relay[0]["revision"].as_u64().ok_or("revision")?;
    assert_eq!(
        request(addr, "POST", "/console/api/relays/radio", &auth, "")
            .await?
            .status,
        403
    );
    let reply = request(
        addr,
        "POST",
        &format!("/console/api/relays/radio?revision={revision}"),
        &protected,
        "",
    )
    .await?;
    assert_eq!(reply.status, 202);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&reply.body)?["desired_running"],
        true
    );
    assert_eq!(
        request(
            addr,
            "POST",
            &format!("/console/api/relays/radio?revision={revision}"),
            &protected,
            ""
        )
        .await?
        .status,
        409
    );
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}

#[tokio::test]
async fn public_url_is_normalized_for_console_links_and_validated() -> Result {
    let file = File::new()?;
    let with = |url: Option<&str>| {
        config(UiConfig {
            enabled: true,
            username: "admin".into(),
            password_file: Some(file.0.clone()),
            public_url: url.map(str::to_owned),
            ..UiConfig::default()
        })
    };
    for bad in [
        "",
        "radio.example.com",
        "ftp://radio.example.com",
        "https://user:pw@radio.example.com",
        "https://radio.example.com/stream",
        "https://radio.example.com?x=1",
        "https://radio.example.com#frag",
        "https://radio example.com",
    ] {
        assert!(Server::new(with(Some(bad))).is_err(), "{bad:?}");
    }
    let server = Server::new(with(Some("https://radio.example.com:8443/")))?
        .bind()
        .await?;
    let addr = server.address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    let r = login(addr, PASSWORD).await?;
    let auth = format!("Cookie: {}\r\n", cookie(&r)?);
    let session = request(addr, "GET", "/console/session", &auth, "").await?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&session.body)?["public_url"],
        "https://radio.example.com:8443"
    );
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}

async fn serve(
    trusted: bool,
) -> Result<(
    SocketAddr,
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<std::result::Result<(), quikcast::error::Error>>,
    File,
)> {
    let password = File::new()?;
    let mut c = config(UiConfig {
        enabled: true,
        username: "admin".into(),
        password_file: Some(password.0.clone()),
        ..UiConfig::default()
    });
    if trusted {
        c.trusted_proxies.ips = vec!["127.0.0.1".into()];
    }
    let server = Server::new(c)?.bind().await?;
    let addr = server.address()?;
    let stop = server.shutdown_token();
    let task = tokio::spawn(server.run());
    Ok((addr, stop, task, password))
}

#[tokio::test]
async fn trusted_proxy_prefix_is_applied_to_pages_cookie_and_session() -> Result {
    let (addr, stop, task, _password) = serve(true).await?;
    let prefix = "X-Forwarded-Prefix: /28000\r\n";
    let page = request(addr, "GET", "/console", prefix, "").await?;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("href=\"/28000/console/style.css\""));
    assert!(page.body.contains("src=\"/28000/console/app.js\""));
    assert!(page.body.contains("href=\"/28000/console\""));
    assert!(page.body.contains("data-prefix=\"/28000\""));
    assert!(!page.body.contains("=\"/console"));
    let headers = format!("X-Quikcast-UI: 1\r\nContent-Type: application/json\r\n{prefix}");
    let body = serde_json::json!({"username":"admin","password":PASSWORD}).to_string();
    let signed_in = request(addr, "POST", "/console/login", &headers, &body).await?;
    assert_eq!(signed_in.status, 204);
    assert!(signed_in.headers.contains("Path=/28000/console;"));
    let session = cookie(&signed_in)?;
    let operator = request(
        addr,
        "GET",
        "/console",
        &format!("Cookie: {session}\r\n{prefix}"),
        "",
    )
    .await?;
    assert!(operator.body.contains("data-mode=\"private\""));
    assert!(operator.body.contains("src=\"/28000/console/app.js\""));
    let info = request(
        addr,
        "GET",
        "/console/session",
        &format!("Cookie: {session}\r\nX-Quikcast-UI: 1\r\n{prefix}"),
        "",
    )
    .await?;
    assert_eq!(info.status, 200);
    let csrf = serde_json::from_str::<serde_json::Value>(&info.body)?["csrf"]
        .as_str()
        .ok_or("csrf")?
        .to_owned();
    let out = request(
        addr,
        "POST",
        "/console/logout",
        &format!("Cookie: {session}\r\nX-Quikcast-UI: 1\r\nX-CSRF-Token: {csrf}\r\n{prefix}"),
        "",
    )
    .await?;
    assert_eq!(out.status, 204);
    assert!(out.headers.contains("Path=/28000/console;"));
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}

#[tokio::test]
async fn forwarded_prefix_is_ignored_from_untrusted_peers_and_when_invalid() -> Result {
    let (addr, stop, task, _password) = serve(false).await?;
    let plain = request(addr, "GET", "/console", "", "").await?;
    let spoofed = request(
        addr,
        "GET",
        "/console",
        "X-Forwarded-Prefix: /28000\r\n",
        "",
    )
    .await?;
    assert_eq!(spoofed.body, plain.body);
    assert!(plain.body.contains("href=\"/console/style.css\""));
    let headers =
        "X-Quikcast-UI: 1\r\nContent-Type: application/json\r\nX-Forwarded-Prefix: /28000\r\n";
    let body = serde_json::json!({"username":"admin","password":PASSWORD}).to_string();
    let r = request(addr, "POST", "/console/login", headers, &body).await?;
    assert!(r.headers.contains("Path=/console;"));
    assert!(!r.headers.contains("28000"));
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;

    let (addr, stop, task, _password) = serve(true).await?;
    let plain = request(addr, "GET", "/console", "", "").await?;
    for bad in [
        "/",
        "28000",
        "/28000/",
        "//x",
        "/a/../b",
        "/a\"onload=x",
        "/a b",
        "/a<b>",
    ] {
        let r = request(
            addr,
            "GET",
            "/console",
            &format!("X-Forwarded-Prefix: {bad}\r\n"),
            "",
        )
        .await?;
        assert_eq!(r.body, plain.body, "{bad}");
    }
    let twice = "X-Forwarded-Prefix: /a\r\nX-Forwarded-Prefix: /b\r\n";
    assert_eq!(
        request(addr, "GET", "/console", twice, "").await?.body,
        plain.body
    );
    let long = format!("X-Forwarded-Prefix: /{}\r\n", "a".repeat(128));
    assert_eq!(
        request(addr, "GET", "/console", &long, "").await?.body,
        plain.body
    );
    stop.cancel();
    timeout(Duration::from_secs(3), task).await???;
    Ok(())
}
