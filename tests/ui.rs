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
const AUDIO: &[u8] = include_bytes!("../fixtures/icecast/2.5.0/tone.mp3");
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
    let text = String::from_utf8(bytes)?;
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
        "/ui/login",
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
#[tokio::test]
async fn disabled_routes_and_public_allowlist_assets_and_management_boundary() -> Result {
    for enabled in [false, true] {
        let server = Server::new(config(UiConfig {
            enabled,
            mode: UiMode::Public,
            public_mounts: vec!["/radio".into()],
            ..UiConfig::default()
        }))?
        .bind()
        .await?;
        let addr = server.address()?;
        let admin = server.admin_address()?;
        let stop = server.shutdown_token();
        let task = tokio::spawn(server.run());
        for path in [
            "/ui",
            "/ui/status",
            "/ui/style.css",
            "/ui/uikit.min.css",
            "/ui/app.js",
        ] {
            let r = request(addr, "GET", path, "", "").await?;
            assert_eq!(r.status, if enabled { 200 } else { 404 }, "{path}");
            if enabled {
                assert!(r.headers.contains("cache-control: no-store"));
                assert!(r.headers.contains("content-security-policy:"));
            }
        }
        for path in ["/ui/login", "/ui/logout"] {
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
            let r = request(addr, "GET", "/ui/status", "", "").await?;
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
                    "listeners",
                    "mounts",
                    "state",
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
                vec!["available", "codec", "content_type", "listeners", "mount"]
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
                ("/ui", "text/html"),
                ("/ui/app.js", "text/javascript"),
                ("/ui/style.css", "text/css"),
                ("/ui/uikit.min.css", "text/css"),
            ] {
                assert!(
                    request(addr, "GET", path, "", "")
                        .await?
                        .headers
                        .contains(mime)
                );
            }
        }
        stop.cancel();
        timeout(Duration::from_secs(3), task).await???;
    }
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
        request(addr, "GET", "/ui", "", "")
            .await?
            .body
            .contains("Operator login")
    );
    assert_eq!(login(addr, "wrong").await?.status, 401);
    assert_eq!(
        request(
            addr,
            "POST",
            "/ui/login",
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
            "/ui/login",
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
        "Path=/ui",
    ] {
        assert!(r.headers.contains(flag));
    }
    assert_eq!(
        request(addr, "GET", "/ui/status", "", "").await?.status,
        200
    );
    let cookie = cookie(&r)?;
    let auth = format!("Cookie: {cookie}\r\n");
    assert!(
        request(addr, "GET", "/ui", &auth, "")
            .await?
            .body
            .contains("data-mode=\"private\"")
    );
    let r = request(addr, "GET", "/ui/session", &auth, "").await?;
    let token = serde_json::from_str::<serde_json::Value>(&r.body)?["csrf"]
        .as_str()
        .ok_or("csrf")?
        .to_owned();
    for path in [
        "/ui/api/server",
        "/ui/api/stats",
        "/ui/api/mounts",
        "/ui/api/relays",
        "/ui/api/listeners?mount=%2Fradio",
    ] {
        let r = request(addr, "GET", path, &auth, "").await?;
        assert_eq!(r.status, 200);
        assert!(!r.body.contains(PASSWORD));
    }
    assert_eq!(
        request(addr, "POST", "/ui/api/server/drain", &auth, "")
            .await?
            .status,
        403
    );
    let protected = format!("{auth}X-Quikcast-UI: 1\r\nX-CSRF-Token: {token}\r\n");
    assert_eq!(
        request(
            addr,
            "POST",
            "/ui/api/server/drain",
            &format!("{protected}Sec-Fetch-Site: cross-site\r\n"),
            ""
        )
        .await?
        .status,
        403
    );
    let r = request(addr, "POST", "/ui/api/server/drain", &protected, "").await?;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("draining"));
    assert_eq!(
        request(addr, "POST", "/ui/logout", &protected, "")
            .await?
            .status,
        204
    );
    assert_eq!(
        request(addr, "GET", "/ui/api/server", &auth, "")
            .await?
            .status,
        401
    );
    assert!(
        request(addr, "GET", "/ui", "", "")
            .await?
            .body
            .contains("Operator login")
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
    ] {
        std::fs::write(&file.0, bytes)?;
        assert!(Server::new(config(valid.clone())).is_err());
    }
    std::fs::write(&file.0, "short\r\n")?;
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
        request(addr, "GET", "/ui/api/server", &auth, "")
            .await?
            .status,
        200
    );
    std::fs::write(&password.0, "")?;
    assert!(reload.reload().await.is_err());
    assert_eq!(
        request(addr, "GET", "/ui/api/server", &auth, "")
            .await?
            .status,
        200
    );
    std::fs::write(&password.0, "rotated-secret")?;
    reload.reload().await?;
    assert_eq!(
        request(addr, "GET", "/ui/api/server", &auth, "")
            .await?
            .status,
        401
    );
    assert_eq!(login(addr, PASSWORD).await?.status, 401);
    assert_eq!(login(addr, "rotated-secret").await?.status, 204);
    write("public", true)?;
    reload.reload().await?;
    assert!(
        request(addr, "GET", "/ui", "", "")
            .await?
            .body
            .contains("data-mode=\"public\"")
    );
    assert_eq!(
        request(addr, "GET", "/ui/api/server", &auth, "")
            .await?
            .status,
        404
    );
    write("private", true)?;
    reload.reload().await?;
    assert_eq!(
        request(addr, "GET", "/ui/api/server", &auth, "")
            .await?
            .status,
        401
    );
    write("private", false)?;
    reload.reload().await?;
    for path in ["/ui", "/ui/login", "/ui/logout", "/ui/status", "/ui/app.js"] {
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
    let r = request(addr, "GET", "/ui/session", &auth, "").await?;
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
            request(addr, "GET", "/ui/api/stats", &auth, "")
                .await?
                .status,
            200
        );
    }
    let n = timeout(Duration::from_secs(3), listener.read(&mut received)).await??;
    assert!(n > 0);
    let r = request(addr, "GET", "/ui/api/listeners?mount=%2Fradio", &auth, "").await?;
    let j: serde_json::Value = serde_json::from_str(&r.body)?;
    let id = j["items"][0]["id"].as_str().ok_or("listener id")?;
    assert_eq!(
        request(
            addr,
            "DELETE",
            &format!("/ui/api/listeners/{id}"),
            &protected,
            ""
        )
        .await?
        .status,
        204
    );
    let r = request(addr, "GET", "/ui/api/mounts/radio", &auth, "").await?;
    let j: serde_json::Value = serde_json::from_str(&r.body)?;
    let generation = j["source"]["generation"].as_u64().ok_or("generation")?;
    assert_eq!(
        request(
            addr,
            "DELETE",
            &format!("/ui/api/sources/radio?generation={}", generation + 1),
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
            &format!("/ui/api/sources/radio?generation={generation}"),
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
    let session = request(addr, "GET", "/ui/session", &auth, "").await?;
    let token = serde_json::from_str::<serde_json::Value>(&session.body)?["csrf"]
        .as_str()
        .ok_or("csrf")?
        .to_owned();
    let protected = format!("{auth}X-Quikcast-UI: 1\r\nX-CSRF-Token: {token}\r\n");
    let reply = request(addr, "GET", "/ui/api/relays", &auth, "").await?;
    assert!(!reply.body.contains("secret-query"));
    let relay: serde_json::Value = serde_json::from_str(&reply.body)?;
    assert_eq!(relay[0]["desired_running"], false);
    let revision = relay[0]["revision"].as_u64().ok_or("revision")?;
    assert_eq!(
        request(addr, "POST", "/ui/api/relays/radio", &auth, "")
            .await?
            .status,
        403
    );
    let reply = request(
        addr,
        "POST",
        &format!("/ui/api/relays/radio?revision={revision}"),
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
            &format!("/ui/api/relays/radio?revision={revision}"),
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
