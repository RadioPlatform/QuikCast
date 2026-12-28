//! Optional presentation adapter. No UI state is allocated when disabled.
use crate::{
    config::{UiConfig, UiMode},
    error::Error,
    protocol::{Framing, Head},
    server::{HttpBody, Runtime, finite},
};
use http::{HeaderValue, Method, Response, StatusCode};
use http_body_util::BodyExt;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const MIN_TTL_S: u64 = 60;
const MAX_TTL_S: u64 = 30 * 24 * 3600;
const MAX_SESSIONS: usize = 128;
const COOKIE: &str = "quikcast_ui";
const MAX_LOGIN_CLIENTS: usize = 256;
const MAX_LOGIN_BODIES: usize = 32;
const LOGIN_WINDOW: Duration = Duration::from_secs(1);
struct Session {
    expires: Instant,
    csrf: String,
}
struct Sessions {
    entries: HashMap<String, Session>,
}
struct LoginWindow {
    started: Instant,
    attempts: u8,
}
#[derive(Default)]
struct LoginThrottle {
    clients: HashMap<IpAddr, LoginWindow>,
}
impl LoginThrottle {
    fn admit(&mut self, ip: IpAddr, now: Instant) -> bool {
        // One IPv6 network is one client, or rotating addresses would reset the limit.
        let ip = crate::management::AuthThrottle::client(ip);
        self.clients
            .retain(|_, w| now.duration_since(w.started) < LOGIN_WINDOW);
        if !self.clients.contains_key(&ip) && self.clients.len() >= MAX_LOGIN_CLIENTS {
            // Do not let filling the tracking table lock out previously unseen operators.
            if let Some(oldest) = self
                .clients
                .iter()
                .min_by_key(|(_, w)| w.started)
                .map(|(ip, _)| *ip)
            {
                self.clients.remove(&oldest);
            }
        }
        let window = self.clients.entry(ip).or_insert(LoginWindow {
            started: now,
            attempts: 0,
        });
        if window.attempts >= 5 {
            return false;
        }
        window.attempts += 1;
        true
    }
}

fn valid_password(bytes: &[u8]) -> bool {
    let Ok(password) = std::str::from_utf8(bytes) else {
        return false;
    };
    // Padding remains significant for authentication, but cannot satisfy the minimum.
    let meaningful = password.trim();
    if bytes.len() > 512 || meaningful.chars().count() < 15 {
        return false;
    }
    let lower = meaningful.to_lowercase();
    if [
        "passwordpassword",
        "password123456789",
        "123456789012345",
        "1234567890123456",
        "qwertyuiopasdfgh",
        "abcdefghijklmnop",
        "letmeinletmeinletmein",
    ]
    .contains(&lower.as_str())
    {
        return false;
    }
    // Reject a repeated single character even if it meets the length requirement.
    let mut chars = meaningful.chars();
    let first = chars.next();
    !chars.all(|c| Some(c) == first)
}
/// Validates `ui.public_url`: an http(s) origin only, normalized without a trailing slash.
fn public_url(value: &str) -> Result<String, Error> {
    let invalid = || {
        Error::Configuration(
            "ui.public_url must be an http or https origin such as https://radio.example.com",
        )
    };
    if value.is_empty() || value.len() > 256 || value.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(invalid());
    }
    let uri: http::Uri = value.parse().map_err(|_| invalid())?;
    let authority = uri.authority().ok_or_else(invalid)?;
    if !matches!(uri.scheme_str(), Some("http" | "https"))
        || authority.as_str().contains('@')
        || uri.query().is_some()
        || !matches!(uri.path(), "" | "/")
        || value.contains(['#', '?'])
    {
        return Err(invalid());
    }
    Ok(format!(
        "{}://{}",
        uri.scheme_str().ok_or_else(invalid)?,
        authority.as_str()
    ))
}
pub(crate) struct Console {
    mode: UiMode,
    username: String,
    password: [u8; 32],
    secure: bool,
    ttl: Duration,
    /// Configured mounts named for the public status page.
    public_mounts: Vec<String>,
    /// Every mount, including encoder-created ones, is shown on the public status page.
    public_all: bool,
    public_url: Option<String>,
    sessions: Mutex<Sessions>,
    login_throttle: Mutex<LoginThrottle>,
    login_bodies: tokio::sync::Semaphore,
}
impl Console {
    /// Whether the sanitized status page answers at `/`.
    pub(crate) fn serves_public_page(&self) -> bool {
        self.mode.has_public_page()
    }
    pub(crate) fn prepare(
        config: &UiConfig,
        mounts: &HashMap<String, Arc<crate::mounts::Mount>>,
        old: Option<&Arc<Self>>,
    ) -> Result<Option<Arc<Self>>, Error> {
        if !config.enabled {
            return Ok(None);
        }
        let (public_all, public_mounts) = match &config.public_mounts {
            // Omitted: a mode with a public page shows every mount; private shows none.
            None => (config.mode.has_public_page(), Vec::new()),
            Some(list) if list.iter().any(|p| p == "*") => {
                if list.len() != 1 {
                    return Err(Error::Configuration(
                        "ui.public_mounts: \"*\" cannot be combined with other entries",
                    ));
                }
                (true, Vec::new())
            }
            Some(list) => {
                if list.iter().collect::<std::collections::HashSet<_>>().len() != list.len()
                    || list.len() > mounts.len()
                    || list.iter().any(|p| !mounts.contains_key(p))
                {
                    return Err(Error::Configuration(
                        "ui.public_mounts must name existing mounts",
                    ));
                }
                (false, list.clone())
            }
        };
        if !(MIN_TTL_S..=MAX_TTL_S).contains(&config.session_duration) {
            return Err(Error::Configuration(
                "ui.session_duration must be between 60 and 2592000 seconds",
            ));
        }
        let ttl = Duration::from_secs(config.session_duration);
        let public_url = config.public_url.as_deref().map(public_url).transpose()?;
        let mut password = [0; 32];
        if config.mode.has_console() {
            if config.username.is_empty()
                || config.username.len() > 64
                || config.username.bytes().any(|b| !b.is_ascii_graphic())
            {
                return Err(Error::Configuration(
                    "ui.username must contain 1..64 printable non-space bytes",
                ));
            }
            let path = config
                .password_file
                .as_ref()
                .ok_or(Error::Configuration("private UI requires password_file"))?;
            let bytes = crate::secrets::read(path, "password_file", 512)?;
            if !valid_password(&bytes) {
                return Err(Error::Configuration(
                    "ui.password_file: password must contain at least 15 characters, at most 512 UTF-8 bytes, and must not be an obvious weak password",
                ));
            }
            password = Sha256::digest(&bytes).into();
        }
        if let Some(old) = old
            && old.mode == config.mode
            && old.username == config.username
            && bool::from(old.password.ct_eq(&password))
            && old.secure == config.secure_cookie
            && old.ttl == ttl
            && old.public_mounts == public_mounts
            && old.public_all == public_all
            && old.public_url == public_url
        {
            return Ok(Some(old.clone()));
        }
        Ok(Some(Arc::new(Self {
            mode: config.mode,
            username: config.username.clone(),
            password,
            secure: config.secure_cookie,
            ttl,
            public_mounts,
            public_all,
            public_url,
            sessions: Mutex::new(Sessions {
                entries: HashMap::new(),
            }),
            login_throttle: Mutex::new(LoginThrottle::default()),
            login_bodies: tokio::sync::Semaphore::new(MAX_LOGIN_BODIES),
        })))
    }
    fn token() -> Result<String, Error> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| Error::StateUnavailable)?;
        Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }
    fn cookie_id<'a>(&self, head: &'a Head) -> Option<&'a str> {
        let mut found = None;
        for header in head.headers.get_all("cookie") {
            for item in header.to_str().ok()?.split(';') {
                let Some((name, value)) = item.trim().split_once('=') else {
                    continue;
                };
                if name == COOKIE {
                    if found.is_some()
                        || value.len() != 64
                        || !value.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return None;
                    }
                    found = Some(value);
                }
            }
        }
        found
    }
    fn session(&self, head: &Head) -> Option<String> {
        let id = self.cookie_id(head)?;
        let mut sessions = self.sessions.lock().ok()?;
        // At most MAX_SESSIONS entries are visited, including on login/logout.
        sessions.entries.retain(|_, s| s.expires > Instant::now());
        sessions.entries.get(id).map(|s| s.csrf.clone())
    }
    fn establish(&self, head: &Head, prefix: &str) -> Result<Response<HttpBody>, Error> {
        let id = Self::token()?;
        let csrf = Self::token()?;
        let mut sessions = self.sessions.lock().map_err(|_| Error::StateUnavailable)?;
        sessions.entries.retain(|_, s| s.expires > Instant::now());
        if let Some(previous) = self.cookie_id(head) {
            sessions.entries.remove(previous);
        }
        if sessions.entries.len() >= MAX_SESSIONS {
            return Ok(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "UI session capacity reached",
            ));
        }
        sessions.entries.insert(
            id.clone(),
            Session {
                csrf,
                expires: Instant::now() + self.ttl,
            },
        );
        let mut r = response(StatusCode::NO_CONTENT, "", "text/plain");
        r.headers_mut()
            .insert("set-cookie", self.cookie(&id, self.ttl.as_secs(), prefix)?);
        Ok(r)
    }
    fn cookie(&self, id: &str, age: u64, prefix: &str) -> Result<HeaderValue, Error> {
        HeaderValue::from_str(&format!(
            "{COOKIE}={id}; Path={prefix}/console; HttpOnly; SameSite=Strict; Max-Age={age}{}",
            if self.secure { "; Secure" } else { "" }
        ))
        .map_err(|_| Error::StateUnavailable)
    }
}
const MAX_PREFIX: usize = 128;
/// Validates an `X-Forwarded-Prefix` value: an absolute path without trailing
/// slash, empty segments or `..`, limited to URL-safe path characters.
fn valid_prefix(value: &str) -> bool {
    value.len() <= MAX_PREFIX
        && value.starts_with('/')
        && !value.ends_with('/')
        && !value.contains("//")
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-' | b'/'))
}
/// The path prefix a trusted reverse proxy stripped before forwarding, or an
/// empty string. Untrusted peers, repeated headers and invalid values yield none.
fn forwarded_prefix(head: &Head, config: &crate::reload::Snapshot) -> String {
    let trusted = head.connection.remote_address.is_some_and(|peer| {
        config
            .trusted_proxies
            .contains(crate::client::canonical_ip(peer.ip()))
    });
    if !trusted {
        return String::new();
    }
    let mut values = head.headers.get_all("x-forwarded-prefix").iter();
    match (values.next(), values.next()) {
        (Some(v), None) => v
            .to_str()
            .ok()
            .filter(|v| valid_prefix(v))
            .map(str::to_owned)
            .unwrap_or_default(),
        _ => String::new(),
    }
}
/// Prefixes the page's absolute URLs and exposes the prefix to `app.js`.
fn prefixed_page(html: &[u8], prefix: &str) -> bytes::Bytes {
    if prefix.is_empty() {
        return bytes::Bytes::copy_from_slice(html);
    }
    let text = String::from_utf8_lossy(html)
        .replace("=\"/console", &format!("=\"{prefix}/console"))
        .replace("=\"/\"", &format!("=\"{prefix}/\""))
        .replacen("<body ", &format!("<body data-prefix=\"{prefix}\" "), 1);
    bytes::Bytes::from(text)
}
/// One HTML page. The signed-in console and the public status page may play
/// audio, and only after a visitor presses play; audio elements cannot run code
/// or read data. The sign-in page gets no media policy.
fn page(html: &[u8], prefix: &str, audio: bool) -> Response<HttpBody> {
    let mut page = response(
        StatusCode::OK,
        prefixed_page(html, prefix),
        "text/html; charset=utf-8",
    );
    if audio {
        page.headers_mut().insert(
            "content-security-policy",
            HeaderValue::from_static(CONSOLE_CSP),
        );
    }
    page
}
/// A permanent redirect that keeps the request method.
fn redirect(location: &str) -> Response<HttpBody> {
    let mut r = response(StatusCode::PERMANENT_REDIRECT, "", "text/plain");
    if let Ok(value) = HeaderValue::from_str(location) {
        r.headers_mut().insert("location", value);
    }
    r
}
/// A file built from `ui/src` and checked in under `ui/dist`.
struct Asset {
    path: &'static str,
    mime: &'static str,
    body: &'static [u8],
}
static ASSETS: [Asset; 4] = [
    Asset {
        path: "/console/app.js",
        mime: "text/javascript; charset=utf-8",
        body: include_bytes!("../ui/dist/app.js"),
    },
    Asset {
        path: "/console/style.css",
        mime: "text/css; charset=utf-8",
        body: include_bytes!("../ui/dist/style.css"),
    },
    Asset {
        path: "/console/geist.woff2",
        mime: "font/woff2",
        body: include_bytes!("../ui/dist/geist.woff2"),
    },
    Asset {
        path: "/console/geist-mono.woff2",
        mime: "font/woff2",
        body: include_bytes!("../ui/dist/geist-mono.woff2"),
    },
];
/// One hash per asset, so a browser downloads each file once per Quikcast build.
static ETAGS: LazyLock<[String; 4]> = LazyLock::new(|| {
    ASSETS
        .each_ref()
        .map(|asset| format!("\"{:.16x}\"", Sha256::digest(asset.body)))
});
/// Assets hold nothing private, so browsers keep them and only ask whether they changed.
fn asset(path: &str, head: &Head) -> Response<HttpBody> {
    let Some((asset, etag)) = ASSETS
        .iter()
        .zip(ETAGS.iter())
        .find(|(asset, _)| asset.path == path)
    else {
        return error(StatusCode::NOT_FOUND, "Not found");
    };
    let unchanged = head
        .headers
        .get("if-none-match")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|tag| tag.trim().trim_start_matches("W/") == etag)
        });
    let mut r = if unchanged {
        response(StatusCode::NOT_MODIFIED, bytes::Bytes::new(), asset.mime)
    } else {
        response(StatusCode::OK, asset.body, asset.mime)
    };
    r.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-cache"));
    if let Ok(value) = HeaderValue::from_str(etag) {
        r.headers_mut().insert("etag", value);
    }
    r
}
const CONSOLE_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; img-src 'self'; media-src http: https:; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";
fn response(
    status: StatusCode,
    body: impl Into<bytes::Bytes>,
    mime: &'static str,
) -> Response<HttpBody> {
    let mut r = finite(status, body);
    for (key, value) in [
        ("content-type", mime),
        ("cache-control", "no-store"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
        ),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
    ] {
        r.headers_mut().insert(key, HeaderValue::from_static(value));
    }
    r
}
fn error(status: StatusCode, message: &'static str) -> Response<HttpBody> {
    response(status, message, "text/plain; charset=utf-8")
}
fn json<T: serde::Serialize>(data: &T) -> Result<Response<HttpBody>, Error> {
    Ok(response(
        StatusCode::OK,
        serde_json::to_vec(data).map_err(|_| Error::StateUnavailable)?,
        "application/json",
    ))
}
// A non-simple custom header forces browser CORS preflight. This server grants no
// CORS access; per-session token additionally protects authenticated mutations.
fn browser_request(head: &Head) -> bool {
    head.headers.get("x-quikcast-ui").is_some_and(|v| v == "1")
        && !head
            .headers
            .get("sec-fetch-site")
            .is_some_and(|v| v == "cross-site")
}
#[derive(serde::Serialize)]
struct PublicMount {
    mount: String,
    /// The station name the encoder announced; absent while off air or when it gave none.
    name: Option<String>,
    /// What is playing, when the source has sent a title.
    title: Option<String>,
    available: bool,
    codec: Option<&'static str>,
    content_type: Option<&'static str>,
    /// As announced by the encoder; absent when it does not say.
    bitrate_kbps: Option<u32>,
    /// Absent when the operator keeps this mount's count private.
    listeners: Option<usize>,
}
#[derive(serde::Serialize)]
struct PublicStatus {
    version: &'static str,
    state: &'static str,
    uptime_ms: u64,
    active_sources: u64,
    /// Absent when any mount keeps its count private, since the total would reveal it.
    listeners: Option<u64>,
    hls_available: bool,
    /// Where listeners reach the streams, so the status page can offer play buttons.
    public_url: Option<String>,
    listen_port: u16,
    tls: bool,
    /// The request reached the streaming listener, so the streams share the page's address.
    public_listener: bool,
    mounts: Vec<PublicMount>,
}
fn status(
    ui: &Console,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
    public_listener: bool,
) -> Result<Response<HttpBody>, Error> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut infos = Vec::new();
    if ui.public_all {
        // Configured and encoder-created mounts alike, in a stable order.
        for mount in runtime.all_mounts()? {
            infos.push(mount.snapshot()?);
        }
        infos.sort_by(|a, b| a.path.cmp(&b.path));
    } else {
        for path in &ui.public_mounts {
            infos.push(
                runtime
                    .mounts()
                    .get(path)
                    .ok_or(Error::StateUnavailable)?
                    .snapshot()?,
            );
        }
    }
    let mounts = infos
        .into_iter()
        .map(|info| PublicMount {
            name: info
                .source
                .as_ref()
                .and_then(|s| s.source_metadata.name())
                .map(str::to_owned),
            title: info
                .source
                .as_ref()
                .map(|s| s.track.title.trim())
                .filter(|title| !title.is_empty())
                .map(str::to_owned),
            available: info.source.as_ref().is_some_and(|s| s.state == "streaming"),
            codec: info.source.as_ref().and_then(|s| s.codec),
            content_type: info.source.as_ref().map(|s| s.content_type),
            bitrate_kbps: info
                .source
                .as_ref()
                .and_then(|s| s.source_metadata.declared_bitrate_kbps),
            listeners: (!config.hides_listener_count(&info.path)).then_some(info.active_listeners),
            mount: info.path,
        })
        .collect::<Vec<_>>();
    json(&PublicStatus {
        version: env!("CARGO_PKG_VERSION"),
        state: if runtime.shutdown.is_cancelled() {
            "shutting_down"
        } else if runtime.lifecycle.is_draining() {
            "draining"
        } else {
            "running"
        },
        uptime_ms: runtime.started.elapsed().as_millis() as u64,
        active_sources: runtime.metrics.active_sources.load(Relaxed),
        listeners: (!config.hides_listener_total())
            .then(|| runtime.metrics.active_listeners.load(Relaxed)),
        hls_available: runtime
            .hls()
            .as_ref()
            .map(|h| {
                h.operational_streams().and_then(|streams| {
                    for stream in streams {
                        if h.operational_renditions(&stream.name)?
                            .iter()
                            .any(|r| r.advertised_segment_count > 0)
                        {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                })
            })
            .transpose()?
            .unwrap_or(false),
        public_url: ui.public_url.clone(),
        listen_port: runtime.static_config.listen_port(),
        tls: config.tls.is_some(),
        public_listener,
        mounts,
    })
}
pub(crate) async fn route(
    request: hyper::Request<hyper::body::Incoming>,
    head: &Head,
    runtime: &Runtime,
    public_listener: bool,
) -> Response<HttpBody> {
    // Resolve the current snapshot, including for a connection accepted before HUP.
    let config = runtime.config.load_full();
    match inner(request, head, runtime, &config, public_listener).await {
        Ok(r) => r,
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to load server state",
        ),
    }
}
async fn inner(
    request: hyper::Request<hyper::body::Incoming>,
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
    public_listener: bool,
) -> Result<Response<HttpBody>, Error> {
    let Some(ui) = config.ui.as_ref() else {
        return Ok(error(StatusCode::NOT_FOUND, "Not found"));
    };
    if head.expect {
        return Ok(error(StatusCode::BAD_REQUEST, "Unexpected body"));
    }
    // The console used to live at /ui; send old bookmarks and widgets along.
    if head.path == "/ui" || head.path.starts_with("/ui/") {
        let prefix = forwarded_prefix(head, config);
        let query = if head.query.is_empty() {
            String::new()
        } else {
            format!("?{}", head.query)
        };
        return Ok(redirect(&format!(
            "{prefix}/console{}{query}",
            &head.path[3..]
        )));
    }
    if head.path != "/console/login" && !matches!(head.framing, Framing::Raw | Framing::Length(0)) {
        return Ok(error(StatusCode::BAD_REQUEST, "Unexpected body"));
    }
    let get = head.method == Method::GET;
    let prefix = forwarded_prefix(head, config);
    if !head.query.is_empty() && !head.path.starts_with("/console/api/") {
        return Ok(error(StatusCode::BAD_REQUEST, "Unexpected query"));
    }
    match head.path.as_str() {
        path if get && ASSETS.iter().any(|a| a.path == path) => {
            return Ok(asset(path, head));
        }
        "/console/status" if get => return status(ui, runtime, config, public_listener),
        "/" if get && ui.mode.has_public_page() => {
            return Ok(page(include_bytes!("../ui/public.html"), &prefix, true));
        }
        "/console" if get => {
            if !ui.mode.has_console() {
                // Public-only servers have no console; the status page is at the root.
                return Ok(redirect(&format!("{prefix}/")));
            }
            return Ok(if ui.session(head).is_some() {
                page(include_bytes!("../ui/operator.html"), &prefix, true)
            } else {
                page(include_bytes!("../ui/login.html"), &prefix, false)
            });
        }
        "/console/login" if ui.mode.has_console() && head.method == Method::POST => {
            if !browser_request(head)
                || head
                    .headers
                    .get("content-type")
                    .is_none_or(|v| v != "application/json")
            {
                return Ok(error(
                    StatusCode::FORBIDDEN,
                    "Protected login request required",
                ));
            }
            if !matches!(head.framing, Framing::Length(n) if n <= 2048) {
                return Ok(error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Login body exceeds limit",
                ));
            }
            {
                let ip = head.connection.client_ip.ok_or(Error::StateUnavailable)?;
                let mut throttle = ui
                    .login_throttle
                    .lock()
                    .map_err(|_| Error::StateUnavailable)?;
                if !throttle.admit(ip, Instant::now()) {
                    return Ok(error(StatusCode::TOO_MANY_REQUESTS, "Retry login shortly"));
                }
            }
            let Ok(_login_body) = ui.login_bodies.try_acquire() else {
                return Ok(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Login capacity reached",
                ));
            };
            let body = match tokio::time::timeout(
                Duration::from_secs(5),
                http_body_util::Limited::new(request.into_body(), 2048).collect(),
            )
            .await
            {
                Ok(Ok(b)) => b.to_bytes(),
                _ => return Ok(error(StatusCode::BAD_REQUEST, "Unable to read login")),
            };
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Login {
                username: String,
                password: String,
            }
            let login: Login = match serde_json::from_slice(&body) {
                Ok(l) => l,
                Err(_) => return Ok(error(StatusCode::BAD_REQUEST, "Invalid login request")),
            };
            let digest: [u8; 32] = Sha256::digest(login.password.as_bytes()).into();
            let user: [u8; 32] = Sha256::digest(login.username.as_bytes()).into();
            let expected_user: [u8; 32] = Sha256::digest(ui.username.as_bytes()).into();
            if !bool::from(digest.ct_eq(&ui.password) & user.ct_eq(&expected_user)) {
                return Ok(error(StatusCode::UNAUTHORIZED, "Invalid credentials"));
            }
            return ui.establish(head, &prefix);
        }
        _ => {}
    }
    if !ui.mode.has_console() {
        return Ok(error(StatusCode::NOT_FOUND, "Not found"));
    }
    let Some(csrf) = ui.session(head) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Session expired"));
    };
    if head.path == "/console/session" && get {
        return json(&serde_json::json!({
            "csrf": csrf,
            "public_url": ui.public_url,
            "listen_port": runtime.static_config.listen_port(),
            "tls": config.tls.is_some(),
            "public_listener": public_listener,
        }));
    }
    if !get
        && (!browser_request(head)
            || head
                .headers
                .get("x-csrf-token")
                .is_none_or(|v| !bool::from(v.as_bytes().ct_eq(csrf.as_bytes()))))
    {
        return Ok(error(StatusCode::FORBIDDEN, "CSRF protection required"));
    }
    if head.path == "/console/logout" && head.method == Method::POST {
        if let Some(id) = ui.cookie_id(head) {
            ui.sessions
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .entries
                .remove(id);
        }
        let mut r = response(StatusCode::NO_CONTENT, "", "text/plain");
        r.headers_mut()
            .insert("set-cookie", ui.cookie("", 0, &prefix)?);
        return Ok(r);
    }
    if let Some(path) = head.path.strip_prefix("/console/api") {
        // Only presentation reads and the four existing operator actions are allowed.
        let readable = get
            && ([
                "/server",
                "/stats",
                "/mounts",
                "/relays",
                "/hls",
                "/listeners",
                "/history",
            ]
            .contains(&path)
                || ["/mounts/", "/hls/"].iter().any(|p| path.starts_with(p)));
        let actionable = (head.method == Method::POST
            && (path == "/server/drain" || path.starts_with("/relays/")))
            || (head.method == Method::DELETE
                && (path.starts_with("/sources/") || path.starts_with("/listeners/")));
        if readable || actionable {
            let adapted = Head {
                method: head.method.clone(),
                path: format!("/api{path}"),
                query: head.query.clone(),
                headers: http::HeaderMap::new(),
                framing: Framing::Length(0),
                expect: false,
                connection: head.connection.clone(),
            };
            let mut r = crate::management::dispatch(&adapted, runtime, config)
                .unwrap_or_else(crate::management::domain_error);
            r.headers_mut()
                .insert("cache-control", HeaderValue::from_static("no-store"));
            r.headers_mut().insert(
                "x-content-type-options",
                HeaderValue::from_static("nosniff"),
            );
            return Ok(r);
        }
    }
    Ok(error(StatusCode::NOT_FOUND, "Not found"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    #[test]
    fn forwarded_prefix_validation() {
        for ok in ["/28000", "/a/b", "/a.b_c~d-e", "/x"] {
            assert!(valid_prefix(ok), "{ok}");
        }
        let long = format!("/{}", "a".repeat(128));
        for bad in [
            "", "/", "28000", "/28000/", "//a", "/a//b", "/..", "/a/../b", "/a b", "/a\"b", "/a<b",
            "/a?x", "/a#x", "/a%2e", "/\u{e9}", &long,
        ] {
            assert!(!valid_prefix(bad), "{bad}");
        }
        assert!(valid_prefix(&format!("/{}", "a".repeat(127))));
    }
    #[test]
    fn prefixed_pages_rewrite_urls_and_expose_prefix() {
        let html = include_bytes!("../ui/login.html");
        assert_eq!(prefixed_page(html, "").as_ref(), html.as_slice());
        let page = String::from_utf8_lossy(&prefixed_page(html, "/28000")).into_owned();
        assert!(page.contains("href=\"/28000/console/style.css\""));
        assert!(page.contains("src=\"/28000/console/app.js\""));
        assert!(page.contains("href=\"/28000/console\""));
        assert!(page.contains("<body data-prefix=\"/28000\" data-mode"));
        assert!(!page.contains("=\"/console"));
    }
    #[test]
    fn login_limits_isolate_clients_expire_and_bound_memory()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut throttle = LoginThrottle::default();
        let now = Instant::now();
        let attacker = "192.0.2.1".parse()?;
        let operator = "192.0.2.2".parse()?;
        for _ in 0..5 {
            assert!(throttle.admit(attacker, now));
        }
        assert!(!throttle.admit(attacker, now));
        assert!(!throttle.admit("::ffff:192.0.2.1".parse()?, now));
        assert!(throttle.admit(operator, now));
        for host in 1..=5u128 {
            assert!(throttle.admit(IpAddr::V6(((1 << 64) + host).into()), now));
        }
        assert!(!throttle.admit(IpAddr::V6(((1 << 64) + 6u128).into()), now));
        assert!(throttle.admit(attacker, now + LOGIN_WINDOW));
        assert_eq!(throttle.clients.len(), 1);
        for index in 0..MAX_LOGIN_CLIENTS * 2 {
            let ip = IpAddr::V6(std::net::Ipv6Addr::from((index as u128 + 1) << 64));
            assert!(throttle.admit(ip, now + LOGIN_WINDOW));
            assert!(throttle.clients.len() <= MAX_LOGIN_CLIENTS);
        }
        assert!(throttle.admit(operator, now + LOGIN_WINDOW));
        Ok(())
    }

    #[test]
    fn password_policy_counts_unicode_characters_and_preserves_byte_ceiling() {
        for password in [
            "x",
            "abcdefghijklmn",
            "passwordpassword",
            "PASSWORD123456789",
            "123456789012345",
            "xxxxxxxxxxxxxxx",
            "               ",
            "x              ",
            " passwordpassword ",
            "éééééééé",
        ] {
            assert!(!valid_password(password.as_bytes()), "{password}");
        }
        assert!(valid_password("a-long-passphrase".as_bytes()));
        assert!(valid_password("日月火水木金土星空雨雲雪花山川".as_bytes()));
        let mut maximum = b"a-long-passphrase".to_vec();
        maximum.resize(512, b'x');
        assert!(valid_password(&maximum));
        maximum.push(b'x');
        assert!(!valid_password(&maximum));
        assert!(!valid_password(&[0xff; 32]));
    }
    #[test]
    fn sessions_are_bounded_expire_and_reject_duplicate_cookies()
    -> Result<(), Box<dyn std::error::Error>> {
        let config = UiConfig {
            enabled: true,
            mode: UiMode::Public,
            ..UiConfig::default()
        };
        let ui = Console::prepare(&config, &HashMap::new(), None)?.ok_or("ui")?;
        let id = "a".repeat(64);
        ui.sessions.lock().map_err(|_| "lock")?.entries.insert(
            id.clone(),
            Session {
                expires: Instant::now() + ui.ttl,
                csrf: "token".into(),
            },
        );
        let head = crate::protocol::parse(
            format!("GET /ui HTTP/1.1\r\nHost: localhost\r\nCookie: {COOKIE}={id}\r\n\r\n")
                .as_bytes(),
        )?;
        assert_eq!(ui.session(&head).as_deref(), Some("token"));
        ui.sessions
            .lock()
            .map_err(|_| "lock")?
            .entries
            .get_mut(&id)
            .ok_or("session")?
            .expires = Instant::now();
        assert!(ui.session(&head).is_none());
        assert!(ui.sessions.lock().map_err(|_| "lock")?.entries.is_empty());
        let head = crate::protocol::parse(format!("GET /ui HTTP/1.1\r\nHost: localhost\r\nCookie: {COOKIE}={id}; {COOKIE}={id}\r\n\r\n").as_bytes())?;
        assert!(ui.cookie_id(&head).is_none());
        let head = crate::protocol::parse(b"GET /ui HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
        for _ in 0..MAX_SESSIONS {
            assert_eq!(ui.establish(&head, "")?.status(), StatusCode::NO_CONTENT);
        }
        assert_eq!(
            ui.establish(&head, "")?.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            ui.sessions.lock().map_err(|_| "lock")?.entries.len(),
            MAX_SESSIONS
        );
        for session in ui.sessions.lock().map_err(|_| "lock")?.entries.values_mut() {
            session.expires = Instant::now();
        }
        assert_eq!(ui.establish(&head, "")?.status(), StatusCode::NO_CONTENT);
        assert_eq!(ui.sessions.lock().map_err(|_| "lock")?.entries.len(), 1);
        Ok(())
    }
    async fn mount_paths(toml: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let config: Config = toml::from_str(toml)?;
        let runtime = crate::server::Server::new(config)?.runtime;
        // A live encoder-created mount next to the configured one.
        let _lease = runtime.dynamic_mounts.claim(
            "/guest",
            crate::protocol::SourceMetadata::default(),
            &runtime,
        )?;
        let config = runtime.config.load_full();
        let ui = config.ui.as_ref().ok_or("ui")?;
        let response = status(ui, &runtime, &config, true)?;
        let data: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        Ok(data["mounts"]
            .as_array()
            .ok_or("mounts")?
            .iter()
            .filter_map(|m| m["mount"].as_str().map(str::to_owned))
            .collect())
    }
    const BASE: &str = "[sources]\nallow_dynamic_mounts=true\nsecret='dynamic-secret-0123456789'\n[[mounts]]\npath='/radio'\nsecret='source-secret-0123456789'\n";
    #[tokio::test]
    async fn a_public_page_lists_every_mount_by_default_including_encoder_created_ones()
    -> Result<(), Box<dyn std::error::Error>> {
        let listed = mount_paths(&format!("{BASE}[ui]\nenabled=true\nmode='public'\n")).await?;
        assert_eq!(listed, ["/guest", "/radio"]);
        let listed = mount_paths(&format!(
            "{BASE}[ui]\nenabled=true\nmode='public'\npublic_mounts=['*']\n"
        ))
        .await?;
        assert_eq!(listed, ["/guest", "/radio"]);
        Ok(())
    }
    #[tokio::test]
    async fn a_mount_can_keep_its_listener_count_off_the_public_page()
    -> Result<(), Box<dyn std::error::Error>> {
        async fn payload(toml: &str) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
            let config: Config = toml::from_str(toml)?;
            let runtime = crate::server::Server::new(config)?.runtime;
            let config = runtime.config.load_full();
            let ui = config.ui.as_ref().ok_or("ui")?;
            let response = status(ui, &runtime, &config, true)?;
            Ok(serde_json::from_slice(
                &response.into_body().collect().await?.to_bytes(),
            )?)
        }
        let mounts = "[[mounts]]\npath='/radio'\nsecret='source-secret-0123456789'\n[[mounts]]\npath='/talk'\nsecret='source-secret-0123456789'\n";
        let ui = "[ui]\nenabled=true\nmode='public'\n";
        // Default: every count and the total are shown.
        let shown = payload(&format!("{mounts}{ui}")).await?;
        assert!(shown["listeners"].is_number());
        assert!(shown["mounts"][0]["listeners"].is_number());
        assert!(shown["mounts"][1]["listeners"].is_number());
        // One mount opts out: its count and the total (which would reveal it) are absent,
        // while the other mount still shows its own.
        let hidden = payload(&format!(
            "[[mounts]]\npath='/radio'\nsecret='source-secret-0123456789'\n[[mounts]]\npath='/talk'\nsecret='source-secret-0123456789'\nhide_listener_count=true\n{ui}"
        ))
        .await?;
        assert!(hidden["listeners"].is_null());
        assert!(hidden["mounts"][0]["listeners"].is_number());
        assert_eq!(hidden["mounts"][1]["mount"], "/talk");
        assert!(hidden["mounts"][1]["listeners"].is_null());
        Ok(())
    }
    #[tokio::test]
    async fn the_public_page_names_the_station_of_a_live_mount()
    -> Result<(), Box<dyn std::error::Error>> {
        let config: Config = toml::from_str(&format!("{BASE}[ui]\nenabled=true\nmode='public'\n"))?;
        let runtime = crate::server::Server::new(config)?.runtime;
        let mut headers = hyper::HeaderMap::new();
        headers.insert("ice-name", "Demo FM".parse()?);
        let _lease = runtime.dynamic_mounts.claim(
            "/guest",
            crate::protocol::SourceMetadata::from_headers(&headers)?,
            &runtime,
        )?;
        let config = runtime.config.load_full();
        let ui = config.ui.as_ref().ok_or("ui")?;
        let response = status(ui, &runtime, &config, true)?;
        let shown: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(shown["mounts"][0]["mount"], "/guest");
        assert_eq!(shown["mounts"][0]["name"], "Demo FM");
        assert!(shown["mounts"][0]["title"].is_null());
        // A mount with no source has neither.
        assert!(shown["mounts"][1]["name"].is_null());
        Ok(())
    }
    #[tokio::test]
    async fn the_global_setting_hides_every_count_including_encoder_created_mounts()
    -> Result<(), Box<dyn std::error::Error>> {
        let config: Config = toml::from_str(&format!(
            "{BASE}[ui]\nenabled=true\nmode='public'\nhide_listener_count=true\n"
        ))?;
        let runtime = crate::server::Server::new(config)?.runtime;
        let _lease = runtime.dynamic_mounts.claim(
            "/guest",
            crate::protocol::SourceMetadata::default(),
            &runtime,
        )?;
        let config = runtime.config.load_full();
        let ui = config.ui.as_ref().ok_or("ui")?;
        let response = status(ui, &runtime, &config, true)?;
        let shown: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert!(shown["listeners"].is_null());
        let mounts = shown["mounts"].as_array().ok_or("mounts")?;
        assert_eq!(mounts.len(), 2);
        assert!(mounts.iter().all(|m| m["listeners"].is_null()));
        // It also covers `/status-json.xsl`, which answers without the console.
        let config: Config = toml::from_str(&format!("{BASE}[ui]\nhide_listener_count=true\n"))?;
        let config = crate::server::Server::new(config)?
            .runtime
            .config
            .load_full();
        assert!(config.ui.is_none());
        assert!(config.hides_listener_count("/radio") && config.hides_listener_count("/guest"));
        Ok(())
    }
    #[tokio::test]
    async fn an_explicit_list_or_an_empty_list_limits_the_public_page()
    -> Result<(), Box<dyn std::error::Error>> {
        let only = mount_paths(&format!(
            "{BASE}[ui]\nenabled=true\nmode='public'\npublic_mounts=['/radio']\n"
        ))
        .await?;
        assert_eq!(only, ["/radio"]);
        let none = mount_paths(&format!(
            "{BASE}[ui]\nenabled=true\nmode='public'\npublic_mounts=[]\n"
        ))
        .await?;
        assert!(none.is_empty());
        Ok(())
    }
    #[test]
    fn a_wildcard_stands_alone_and_private_mode_discloses_nothing_by_default()
    -> Result<(), Box<dyn std::error::Error>> {
        let wildcard_with_others = UiConfig {
            enabled: true,
            mode: UiMode::Public,
            public_mounts: Some(vec!["*".into(), "/radio".into()]),
            ..UiConfig::default()
        };
        assert!(Console::prepare(&wildcard_with_others, &HashMap::new(), None).is_err());
        let password =
            std::env::temp_dir().join(format!("quikcast-ui-default-{}.pw", std::process::id()));
        std::fs::write(&password, "a-long-unusual-console-password")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&password, std::fs::Permissions::from_mode(0o600))?;
        }
        let private_default = UiConfig {
            enabled: true,
            mode: UiMode::Private,
            username: "admin".into(),
            password_file: Some(password.clone()),
            ..UiConfig::default()
        };
        // Private mode keeps nothing public unless "*" or a list is written down.
        assert!(
            !Console::prepare(&private_default, &HashMap::new(), None)?
                .ok_or("ui")?
                .public_all
        );
        std::fs::remove_file(&password)?;
        let public_default = UiConfig {
            enabled: true,
            mode: UiMode::Public,
            ..UiConfig::default()
        };
        assert!(
            Console::prepare(&public_default, &HashMap::new(), None)?
                .ok_or("ui")?
                .public_all
        );
        Ok(())
    }
    #[tokio::test]
    async fn public_availability_requires_a_started_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let config: Config = toml::from_str(
            "[[mounts]]\npath='/radio'\nsecret='source-secret-0123456789'\n[ui]\nenabled=true\nmode='public'\npublic_mounts=['/radio']\n",
        )?;
        let runtime = crate::server::Server::new(config)?.runtime;
        let config = runtime.config.load_full();
        let ui = config.ui.as_ref().ok_or("ui")?;
        let mount = runtime.mount("/radio")?.ok_or("mount")?;
        let mut source = mount.claim(crate::protocol::SourceMetadata::default())?;
        let response = status(ui, &runtime, &config, true)?;
        let data: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(data["mounts"][0]["available"], false);
        assert!(data["mounts"][0]["bitrate_kbps"].is_null());
        source.start()?;
        let response = status(ui, &runtime, &config, true)?;
        let data: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(data["mounts"][0]["available"], true);
        assert!(data["listen_port"].is_u64());
        assert_eq!(data["tls"], false);
        Ok(())
    }
    #[test]
    fn session_duration_is_bounded_and_sets_the_cookie_lifetime()
    -> Result<(), Box<dyn std::error::Error>> {
        let config = |session_duration| UiConfig {
            enabled: true,
            mode: UiMode::Public,
            session_duration,
            ..UiConfig::default()
        };
        for bad in [0, MIN_TTL_S - 1, MAX_TTL_S + 1] {
            assert!(Console::prepare(&config(bad), &HashMap::new(), None).is_err());
        }
        let ui = Console::prepare(&config(MAX_TTL_S), &HashMap::new(), None)?.ok_or("ui")?;
        let head = crate::protocol::parse(b"GET /ui HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
        let cookie = ui.establish(&head, "")?.headers()["set-cookie"]
            .to_str()?
            .to_owned();
        assert!(cookie.contains(&format!("Max-Age={MAX_TTL_S}")));
        let same = Console::prepare(&config(MAX_TTL_S), &HashMap::new(), Some(&ui))?.ok_or("ui")?;
        assert!(Arc::ptr_eq(&ui, &same));
        let changed =
            Console::prepare(&config(MIN_TTL_S), &HashMap::new(), Some(&ui))?.ok_or("ui")?;
        assert!(!Arc::ptr_eq(&ui, &changed));
        Ok(())
    }
    #[test]
    fn disabled_ui_needs_no_secrets_and_unknown_modes_fail() -> Result<(), Error> {
        assert!(Console::prepare(&UiConfig::default(), &HashMap::new(), None)?.is_none());
        assert!(toml::from_str::<Config>("[ui]\nenabled=true\nmode='unknown'").is_err());
        Ok(())
    }
}
