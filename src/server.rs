use crate::{
    config::{Config, HEADER_BYTES, Limits, MAX_HEADERS},
    error::{DisconnectReason, Error},
    ingest,
    listener::{AudioBody, Observation},
    metrics::Metrics,
    mounts::Mount,
    protocol::{self, Framing, Head},
    transport::{PrefixIo, Stream, WriteProgress},
};
use bytes::Bytes;
use http::{
    Method, Response, StatusCode, Version,
    header::{CONNECTION, CONTENT_TYPE, WWW_AUTHENTICATE},
};
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
    task::JoinSet,
    time::{MissedTickBehavior, interval, timeout},
};
use tokio_util::sync::CancellationToken;

pub(crate) struct Runtime {
    pub dynamic_mounts: Arc<crate::mounts::DynamicMounts>,
    pub(crate) config: arc_swap::ArcSwap<crate::reload::Snapshot>,
    pub(crate) static_config: crate::reload::StaticConfig,
    pub(crate) config_source: Option<crate::reload::Source>,
    pub(crate) reload_preparations: Arc<Semaphore>,
    pub(crate) config_changed: tokio::sync::Notify,
    hls: arc_swap::ArcSwapOption<crate::hls::Hls>,
    pub limits: Limits,
    pub metrics: Arc<Metrics>,
    pub shutdown: CancellationToken,
    pub(crate) lifecycle: Arc<crate::lifecycle::Lifecycle>,
    listeners: Arc<Semaphore>,
    pub(crate) started: std::time::Instant,
    pub(crate) started_at: u64,
    pub(crate) replica: crate::replica::State,
    pub(crate) peers: crate::replica::Peers,
    pub(crate) admin_failures: crate::management::AuthThrottle,
    /// Failed encoder and title-update logins, counted per mount.
    pub(crate) source_failures: crate::management::AuthThrottle,
    pub(crate) bans: crate::bans::Bans,
    pub(crate) revocations: crate::bans::Revocations,
    pub(crate) ip_limits: Arc<crate::bans::IpLimiter>,
    /// Connection rates for the rules file's `ip.rate()`.
    pub(crate) rule_rates: crate::rules::Rates,
}
impl Runtime {
    /// The HLS subsystem while it is enabled. A reload can switch it on or off.
    pub(crate) fn hls(&self) -> Option<Arc<crate::hls::Hls>> {
        self.hls.load_full()
    }
    pub(crate) fn swap_hls(
        &self,
        hls: Option<Arc<crate::hls::Hls>>,
    ) -> Option<Arc<crate::hls::Hls>> {
        self.hls.swap(hls)
    }
    /// The configured mounts as of the current snapshot.
    pub(crate) fn mounts(&self) -> Arc<HashMap<String, Arc<Mount>>> {
        self.config.load().static_mounts.clone()
    }
    pub(crate) fn mount(&self, path: &str) -> Result<Option<Arc<Mount>>, Error> {
        if let Some(mount) = self.mounts().get(path) {
            return Ok(Some(mount.clone()));
        }
        self.dynamic_mounts.get(path)
    }
    pub(crate) fn all_mounts(&self) -> Result<Vec<Arc<Mount>>, Error> {
        let mut mounts: Vec<_> = self.mounts().values().cloned().collect();
        mounts.extend(self.dynamic_mounts.all()?);
        Ok(mounts)
    }
}
pub use crate::reload::ReloadHandle;

pub struct Server {
    listen: SocketAddr,
    admin_listen: SocketAddr,
    pub(crate) runtime: Arc<Runtime>,
}
pub struct BoundServer {
    public: TcpListener,
    admin: TcpListener,
    runtime: Arc<Runtime>,
    descriptor_limit: Option<u64>,
}

/// One imaginary visitor for [`Server::explain`].
pub struct ExplainQuery {
    pub ip: std::net::IpAddr,
    pub ua: String,
    pub mount: String,
    /// A country code or `unknown`, instead of a database lookup.
    pub country: Option<String>,
    /// An ASN (`AS123` or `123`) or `unknown`, instead of a database lookup.
    pub asn: Option<String>,
    /// Check the `source { }` section instead of the listener rules.
    pub source: bool,
    pub referer: Option<String>,
    pub host: Option<String>,
    /// Extra request headers, each `name: value`.
    pub headers: Vec<String>,
    /// The query string, without `?`.
    pub query: String,
    /// `stream`, `hls` or `playlist`; `stream` when omitted.
    pub kind: Option<String>,
    /// Values for `ip.rate()`, `ip.listeners`, `mount.listeners`, `server.listeners`.
    pub rate: Option<u64>,
    pub ip_listeners: Option<u64>,
    pub mount_listeners: Option<u64>,
    pub server_listeners: Option<u64>,
    /// `HH:MM` and `mon`..`sun` in the rules file's timezone; now when omitted.
    pub time: Option<String>,
    pub day: Option<String>,
}
impl Default for ExplainQuery {
    fn default() -> Self {
        Self {
            ip: std::net::IpAddr::from([0, 0, 0, 0]),
            ua: String::new(),
            mount: "/".into(),
            country: None,
            asn: None,
            source: false,
            referer: None,
            host: None,
            headers: Vec::new(),
            query: String::new(),
            kind: None,
            rate: None,
            ip_listeners: None,
            mount_listeners: None,
            server_listeners: None,
            time: None,
            day: None,
        }
    }
}

impl Server {
    /// Synchronous startup preparation: reads bounded secret files before entering Tokio.
    pub fn new(config: Config) -> Result<Self, Error> {
        config
            .validate()
            .map_err(|e| e.context("configuration validation failed"))?;
        let static_config = crate::reload::StaticConfig::new(&config);
        let metrics = Arc::new(Metrics::default());
        let lifecycle = Arc::new(crate::lifecycle::Lifecycle::default());
        let mounts = crate::reload::mount_set(&config, None, &metrics, &lifecycle);
        let dynamic_capacity = config.limits.dynamic_capacity(config.mounts.len())?;
        let snapshot = crate::reload::Snapshot::prepare(&config, &mounts, None, &static_config)?;
        snapshot.apply_silence();
        let hls = config
            .hls
            .map(|config| crate::hls::Hls::new(config, metrics.clone(), lifecycle.clone()))
            .transpose()?
            .map(Arc::new);
        metrics.config_generation.store(1, Ordering::Relaxed);
        let runtime = Arc::new(Runtime {
            config: arc_swap::ArcSwap::from_pointee(snapshot),
            static_config,
            config_source: None,
            reload_preparations: Arc::new(Semaphore::new(1)),
            config_changed: tokio::sync::Notify::new(),
            hls: arc_swap::ArcSwapOption::new(hls),
            dynamic_mounts: Arc::new(crate::mounts::DynamicMounts::new(dynamic_capacity)),
            started: std::time::Instant::now(),
            started_at: crate::management::unix_ms(),
            replica: Default::default(),
            peers: Default::default(),
            admin_failures: Default::default(),
            source_failures: Default::default(),
            bans: Default::default(),
            revocations: Default::default(),
            ip_limits: Default::default(),
            rule_rates: Default::default(),
            listeners: Arc::new(Semaphore::new(config.limits.max_listeners)),
            limits: config.limits,
            metrics,
            shutdown: CancellationToken::new(),
            lifecycle,
        });
        Ok(Self {
            listen: config.listen,
            admin_listen: config.admin_listen,
            runtime,
        })
    }
    /// Load and retain the canonical startup path for subsequent reloads.
    pub fn from_path(path: &std::path::Path) -> Result<Self, Error> {
        let path = std::fs::canonicalize(path).map_err(|e| {
            Error::caused(
                format!("failed to resolve configuration {}", path.display()),
                e,
            )
        })?;
        let log_override = std::env::var("QUIKCAST_LOG").ok();
        let config = crate::reload::load(&path, log_override.as_deref())?;
        let mut server = Self::new(config).map_err(|e| {
            e.context(format!(
                "failed to prepare configuration {}",
                path.display()
            ))
        })?;
        Arc::get_mut(&mut server.runtime)
            .ok_or(Error::StateUnavailable)?
            .config_source = Some(crate::reload::Source { path, log_override });
        Ok(server)
    }
    /// How the rules file treats one imaginary visitor, as the `--explain` report.
    pub fn explain(&self, query: &ExplainQuery) -> Result<String, Error> {
        let config = self.runtime.config.load();
        let rules = config
            .rules
            .as_ref()
            .ok_or(Error::Configuration("--explain needs [access] rules_file"))?;
        let country = query
            .country
            .as_deref()
            .map(|text| match text {
                "unknown" => Ok(None),
                code => crate::access::country_code(&code.to_ascii_uppercase())
                    .map(Some)
                    .ok_or_else(|| {
                        Error::AccessConfiguration(format!(
                            "--country: invalid country code {code:?}"
                        ))
                    }),
            })
            .transpose()?;
        let asn = query
            .asn
            .as_deref()
            .map(|text| match text {
                "unknown" => Ok(None),
                number => number
                    .strip_prefix("AS")
                    .unwrap_or(number)
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .map(Some)
                    .ok_or_else(|| {
                        Error::AccessConfiguration(format!("--asn: invalid ASN {number:?}"))
                    }),
            })
            .transpose()?;
        let bad = |what: &str| Error::AccessConfiguration(what.to_owned());
        let mut headers = http::HeaderMap::new();
        let mut put = |name: &str, value: &str| -> Result<(), Error> {
            let name = http::HeaderName::from_bytes(name.trim().to_ascii_lowercase().as_bytes())
                .map_err(|_| bad("--header: invalid header name"))?;
            let value = http::HeaderValue::from_str(value.trim())
                .map_err(|_| bad("--header: invalid header value"))?;
            headers.append(name, value);
            Ok(())
        };
        if !query.ua.is_empty() {
            put("user-agent", &query.ua)?;
        }
        if let Some(referer) = &query.referer {
            put("referer", referer)?;
        }
        if let Some(host) = &query.host {
            put("host", host)?;
        }
        for line in &query.headers {
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| bad("--header: write it as \"name: value\""))?;
            put(name, value)?;
        }
        let kind = match query.kind.as_deref() {
            _ if query.source => crate::rules::Kind::Source,
            None => crate::rules::Kind::Stream,
            Some(text) => crate::rules::Kind::parse(text)
                .filter(|k| *k != crate::rules::Kind::Source)
                .ok_or_else(|| bad("--kind: use stream, hls or playlist"))?,
        };
        let time = query
            .time
            .as_deref()
            .map(|text| {
                let (h, m) = text
                    .split_once(':')
                    .ok_or_else(|| bad("--time: use HH:MM"))?;
                match (h.parse::<u32>(), m.parse::<u32>()) {
                    (Ok(h), Ok(m)) if h < 24 && m < 60 && text.len() == 5 => Ok(h * 60 + m),
                    _ => Err(bad("--time: use HH:MM")),
                }
            })
            .transpose()?;
        let day = query
            .day
            .as_deref()
            .map(|d| {
                crate::rules::weekday_index(d)
                    .ok_or_else(|| bad("--day: use mon, tue, wed, thu, fri, sat or sun"))
            })
            .transpose()?;
        let probe = crate::rules::Probe {
            ip: query.ip,
            mount: query.mount.clone(),
            kind,
            headers,
            query: query.query.trim_start_matches('?').to_owned(),
            country,
            asn,
            fixed: crate::rules::Fixed {
                rate: query.rate.unwrap_or(1),
                ip_listeners: query.ip_listeners.unwrap_or(0),
                mount_listeners: query.mount_listeners.unwrap_or(0),
                server_listeners: query.server_listeners.unwrap_or(0),
                unix: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64),
            },
            time,
            day,
        };
        Ok(rules.explain(&config.access, &probe, query.source))
    }
    /// Descriptors needed to serve the configured `limits.max_connections` safely.
    pub fn required_descriptors(&self) -> u64 {
        crate::descriptors::required(self.runtime.limits.max_connections)
    }
    pub fn log_filter(&self) -> &str {
        self.runtime.static_config.log_filter()
    }
    pub fn reload_handle(&self) -> ReloadHandle {
        ReloadHandle {
            runtime: self.runtime.clone(),
        }
    }
    pub fn metrics(&self) -> Arc<Metrics> {
        self.runtime.metrics.clone()
    }
    pub async fn bind(self) -> Result<BoundServer, Error> {
        if !self.admin_listen.ip().is_loopback() {
            let config = self.runtime.config.load();
            tracing::warn!(
                admin_listen=%self.admin_listen,
                tls=config.management_remote.as_ref().is_some_and(|r| r.tls),
                allow_list=config.management_remote.as_ref().is_some_and(|r| !r.allowed.is_empty()),
                "management API is reachable beyond loopback"
            );
        }
        Ok(BoundServer {
            public: TcpListener::bind(self.listen).await?,
            admin: TcpListener::bind(self.admin_listen).await?,
            runtime: self.runtime,
            descriptor_limit: None,
        })
    }
}

impl BoundServer {
    /// Size public admission to the process's soft `RLIMIT_NOFILE`, keeping descriptors in reserve
    /// for administration, sources and reloads. Without it only `limits.max_connections` applies.
    pub fn with_descriptor_limit(mut self, soft: u64) -> Self {
        self.descriptor_limit = Some(soft);
        self.runtime
            .metrics
            .open_files_limit
            .store(soft, Ordering::Relaxed);
        self
    }
    pub fn address(&self) -> Result<SocketAddr, Error> {
        Ok(self.public.local_addr()?)
    }
    pub fn admin_address(&self) -> Result<SocketAddr, Error> {
        Ok(self.admin.local_addr()?)
    }
    pub fn metrics(&self) -> Arc<Metrics> {
        self.runtime.metrics.clone()
    }
    pub fn shutdown_token(&self) -> CancellationToken {
        self.runtime.shutdown.clone()
    }

    pub fn reload_handle(&self) -> ReloadHandle {
        ReloadHandle {
            runtime: self.runtime.clone(),
        }
    }

    /// The caller owns this future. All connection tasks are bounded and reaped here.
    pub async fn run(self) -> Result<(), Error> {
        let max_connections = self.runtime.limits.max_connections;
        let public_connections = match self.descriptor_limit {
            Some(soft) => crate::descriptors::public_cap(soft, max_connections),
            None => max_connections,
        };
        if public_connections < max_connections {
            tracing::warn!(
                max_connections,
                effective_max_connections = public_connections,
                open_files_limit = self.descriptor_limit,
                "open-file limit is below limits.max_connections; public admission is reduced to fit. Raise the nofile limit"
            );
        }
        let connections = Arc::new(Semaphore::new(public_connections));
        let handshakes = Arc::new(Semaphore::new(self.runtime.limits.max_handshakes));
        // Public saturation must not prevent health checks or producer/control requests.
        // This separate, fixed reserve keeps total inbound admission bounded.
        let admin_connections = Arc::new(Semaphore::new(32));
        let admin_handshakes = Arc::new(Semaphore::new(16));
        let mut tasks = JoinSet::new();
        let own = [self.public.local_addr()?, self.admin.local_addr()?];
        tasks.spawn(supervise_relays(self.runtime.clone(), own));
        tasks.spawn(supervise_lists(self.runtime.clone(), own));
        tasks.spawn(crate::replica::supervise(self.runtime.clone(), own));
        let mut accept_error = None;
        let mut maintenance = interval(Duration::from_secs(1));
        maintenance.set_missed_tick_behavior(MissedTickBehavior::Skip);
        // Resource exhaustion pauses accepting (not the server): established connections, sources
        // and shutdown keep running while the pause timer is pending.
        let accept_pause = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(accept_pause);
        let mut paused = false;
        let mut faults = 0_u32;
        let mut ticks = 0_u64;
        loop {
            tokio::select! {
                biased;
                _=self.runtime.shutdown.cancelled()=>break,
                _=maintenance.tick()=>{
                    ticks=ticks.wrapping_add(1);
                    if ticks % 5 == 1 {
                        let metrics=self.runtime.metrics.clone();
                        // A directory scan must not run on the reactor.
                        drop(tokio::task::spawn_blocking(move||{
                            if let Some(count)=crate::descriptors::open_count(){metrics.open_files.store(count,Ordering::Relaxed);}
                        }));
                    }
                    let hls=self.runtime.hls();
                    if ticks % 5 == 1 && let Some(hls)=&hls {
                        self.runtime.metrics.history.set_estimated(hls.directory_active_sessions());
                    }
                    if let Some(hls)=&hls && let Err(error)=hls.sweep(){tracing::error!(%error,"HLS maintenance failed");}
                },
                _=&mut accept_pause,if paused=>{paused=false;},
                Some(result)=tasks.join_next(),if !tasks.is_empty()=>log_completion(result),
                result=self.admin.accept(),if !paused=>match result {
                    Ok((socket,peer))=>{faults=0;accept(socket,peer,true,&self.runtime,&admin_connections,&admin_handshakes,&mut tasks)},
                    Err(error)=>match accept_failed(&error,"admin",faults,&self.runtime.metrics) {
                        Some(delay)=>{
                            faults=faults.saturating_add(1);
                            if !delay.is_zero(){paused=true;accept_pause.as_mut().reset(tokio::time::Instant::now()+delay);}
                        },
                        None=>{accept_error=Some(error);break;},
                    },
                },
                result=self.public.accept(),if !paused=>match result {
                    Ok((socket,peer))=>{faults=0;accept(socket,peer,false,&self.runtime,&connections,&handshakes,&mut tasks)},
                    Err(error)=>match accept_failed(&error,"public",faults,&self.runtime.metrics) {
                        Some(delay)=>{
                            faults=faults.saturating_add(1);
                            if !delay.is_zero(){paused=true;accept_pause.as_mut().reset(tokio::time::Instant::now()+delay);}
                        },
                        None=>{accept_error=Some(error);break;},
                    },
                },
            }
        }
        // Close listening descriptors immediately, rather than only when run() returns.
        drop(self.public);
        drop(self.admin);
        self.runtime.shutdown.cancel();
        for mount in self
            .runtime
            .mounts()
            .values()
            .cloned()
            .chain(self.runtime.dynamic_mounts.all().unwrap_or_default())
        {
            mount.shutdown();
        }
        let drain = async {
            while let Some(result) = tasks.join_next().await {
                log_completion(result);
            }
        };
        if timeout(
            Duration::from_millis(self.runtime.limits.shutdown_timeout_ms),
            drain,
        )
        .await
        .is_err()
        {
            tracing::warn!("shutdown deadline reached; aborting remaining supervised connections");
            tasks.abort_all();
            while let Some(result) = tasks.join_next().await {
                log_completion(result);
            }
        }
        if let Some(hls) = self.runtime.hls() {
            hls.close();
        }
        tracing::info!(
            source_bytes_received = self.runtime.metrics.bytes_ingested.load(Ordering::Relaxed),
            listener_bytes_sent = self.runtime.metrics.bytes_served.load(Ordering::Relaxed),
            hls_bytes_sent = self
                .runtime
                .metrics
                .hls_bytes_served
                .load(Ordering::Relaxed),
            cause = if accept_error.is_some() {
                "accept_error"
            } else {
                "requested"
            },
            "server shutdown complete"
        );
        if let Some(error) = accept_error {
            return Err(error.into());
        }
        Ok(())
    }
}

/// `Some(delay)` keeps serving (after `delay`); `None` means the listener is unusable and the
/// server must stop. Errors are logged here because shutdown otherwise reports only the final one.
fn accept_failed(
    error: &std::io::Error,
    listener: &'static str,
    consecutive: u32,
    metrics: &Metrics,
) -> Option<Duration> {
    use crate::descriptors::{AcceptFault, backoff, classify_accept_error};
    crate::observability::add(&metrics.accept_errors, 1);
    let open_files = metrics.open_files.load(Ordering::Relaxed);
    let open_files_limit = metrics.open_files_limit.load(Ordering::Relaxed);
    match classify_accept_error(error) {
        AcceptFault::Transient => {
            tracing::debug!(%error,listener,"accept failed; retrying");
            Some(Duration::ZERO)
        }
        AcceptFault::Exhausted => {
            let delay = backoff(consecutive);
            tracing::error!(%error,listener,open_files,open_files_limit,retry_ms=delay.as_millis() as u64,"accept failed: resources exhausted; pausing accepts");
            Some(delay)
        }
        AcceptFault::Fatal => {
            tracing::error!(%error,listener,open_files,open_files_limit,"accept failed: listener unusable; shutting down");
            None
        }
    }
}

fn log_completion(result: Result<Result<(), Error>, tokio::task::JoinError>) {
    match result {
        Ok(Err(Error::StateUnavailable | Error::SequenceExhausted)) => {
            tracing::error!("connection encountered an internal state fault")
        }
        Ok(Err(error)) => tracing::debug!(%error,"connection ended"),
        Err(error) if !error.is_cancelled() => {
            tracing::error!(%error,"supervised connection task failed")
        }
        _ => {}
    }
}

fn accept(
    socket: TcpStream,
    peer: SocketAddr,
    admin: bool,
    runtime: &Arc<Runtime>,
    connections: &Arc<Semaphore>,
    handshakes: &Arc<Semaphore>,
    tasks: &mut JoinSet<Result<(), Error>>,
) {
    let Ok(connection) = connections.clone().try_acquire_owned() else {
        crate::observability::add(&runtime.metrics.admission_rejections, 1);
        return;
    };
    let Ok(handshake) = handshakes.clone().try_acquire_owned() else {
        crate::observability::add(&runtime.metrics.admission_rejections, 1);
        return;
    };
    let runtime = runtime.clone();
    tasks.spawn(async move {
        let _connection = connection;
        tracing::debug!(remote_ip=%peer.ip(),"connection accepted");
        runtime
            .metrics
            .active_connections
            .fetch_add(1, Ordering::Relaxed);
        let _active = ConnectionCount(runtime.metrics.clone());
        handle(socket, admin, runtime, handshake, peer).await
    });
}

pub(crate) type HttpBody = UnsyncBoxBody<Bytes, Infallible>;
pub(crate) fn finite(status: StatusCode, body: impl Into<Bytes>) -> Response<HttpBody> {
    let mut response = Response::new(Full::new(body.into()).boxed_unsync());
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONNECTION, http::HeaderValue::from_static("close"));
    response.headers_mut().insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert("server", http::HeaderValue::from_static("Quikcast"));
    response
}
pub(crate) fn error_response(error: &Error, metrics: &Metrics) -> Response<HttpBody> {
    metrics.rejected(error);
    let mut response = finite(error.status(), error.public_message());
    if matches!(error, Error::Unauthorized) {
        response.headers_mut().insert(
            WWW_AUTHENTICATE,
            http::HeaderValue::from_static("Basic realm=\"Quikcast source\""),
        );
    }
    if let Error::TooManyFailures(retry) = error {
        response
            .headers_mut()
            .insert("retry-after", http::HeaderValue::from(*retry));
    }
    response
}

pub(crate) async fn write_error<W: tokio::io::AsyncWrite + Unpin>(
    io: &mut W,
    error: &Error,
    deadline: u64,
) -> Result<(), Error> {
    let body = error.public_message();
    let challenge = match error {
        Error::Unauthorized => "WWW-Authenticate: Basic realm=\"Quikcast source\"\r\n".to_owned(),
        Error::TooManyFailures(retry) => format!("Retry-After: {retry}\r\n"),
        _ => String::new(),
    };
    let status = error.status();
    let response = format!(
        "HTTP/1.0 {} {}\r\nServer: Quikcast\r\nConnection: close\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n{challenge}\r\n{body}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("Error"),
        body.len()
    );
    timeout(
        Duration::from_millis(deadline),
        io.write_all(response.as_bytes()),
    )
    .await
    .map_err(|_| Error::ClientDisconnected)??;
    Ok(())
}

async fn handle(
    mut socket: TcpStream,
    admin: bool,
    runtime: Arc<Runtime>,
    handshake: OwnedSemaphorePermit,
    peer: SocketAddr,
) -> Result<(), Error> {
    socket.set_nodelay(true)?;
    runtime
        .metrics
        .active_handshakes
        .fetch_add(1, Ordering::Relaxed);
    let handshaking = HandshakeCount(runtime.metrics.clone());
    let mut peer = peer;
    if admin {
        let config = runtime.config.load();
        if let Some(remote) = &config.management_remote
            && !remote.allowed.is_empty()
        {
            let ip = crate::client::canonical_ip(peer.ip());
            if !remote.allowed.iter().any(|network| network.contains(ip)) {
                runtime.metrics.rejected(&Error::Unauthorized);
                tracing::debug!(remote_ip=%peer.ip(),"admin peer outside management.allowed_ips");
                return Ok(());
            }
        }
    } else {
        let trusted = &runtime.config.load().trusted_proxies;
        if trusted.proxy_protocol() {
            // A listener expecting PROXY protocol never speaks HTTP to other peers.
            if !trusted.contains(peer.ip()) {
                runtime.metrics.rejected(&Error::Unauthorized);
                return Ok(());
            }
            match timeout(
                Duration::from_millis(runtime.limits.header_timeout_ms),
                crate::proxy_protocol::read(&mut socket),
            )
            .await
            {
                Ok(Ok(Some(client))) => peer = client,
                Ok(Ok(None)) => {}
                Ok(Err(Error::ClientDisconnected)) => return Ok(()),
                Ok(Err(error)) => {
                    runtime.metrics.rejected(&error);
                    return Ok(());
                }
                Err(_) => {
                    runtime.metrics.rejected(&Error::HeaderTimeout);
                    return Ok(());
                }
            }
        }
    }
    let admin_tls = admin
        && runtime
            .config
            .load()
            .management_remote
            .as_ref()
            .is_some_and(|r| r.tls);
    let mut socket = match runtime
        .config
        .load()
        .tls
        .clone()
        .filter(|_| !admin || admin_tls)
    {
        Some(acceptor) => {
            let accepted = tokio::select! {
                biased;
                _=runtime.shutdown.cancelled()=>return Ok(()),
                result=timeout(Duration::from_millis(runtime.limits.header_timeout_ms),acceptor.accept(socket))=>result,
            };
            match accepted {
                Ok(Ok(stream)) => Stream::Tls(Box::new(stream)),
                Ok(Err(error)) => {
                    // Plaintext, scanners and bad clients all land here; not an HTTP exchange.
                    runtime.metrics.rejected(&Error::MalformedRequest);
                    tracing::debug!(%error,remote_ip=%peer.ip(),"TLS handshake failed");
                    return Ok(());
                }
                Err(_) => {
                    runtime.metrics.rejected(&Error::HeaderTimeout);
                    return Ok(());
                }
            }
        }
        None => Stream::Plain(socket),
    };
    let mut preface = tokio::select! {
        biased;
        _=runtime.shutdown.cancelled()=>return Ok(()),
        result=timeout(Duration::from_millis(runtime.limits.header_timeout_ms),protocol::preface(&mut socket))=>match result {
            Ok(Ok(preface))=>preface,
            Ok(Err(Error::ClientDisconnected))=>return Ok(()),
            Ok(Err(error))=>{runtime.metrics.rejected(&error);write_error(&mut socket,&error,runtime.limits.write_timeout_ms).await?;return Ok(());},
            Err(_)=>{runtime.metrics.rejected(&Error::HeaderTimeout);write_error(&mut socket,&Error::HeaderTimeout,runtime.limits.write_timeout_ms).await?;return Ok(());},
        }
    };
    drop(handshake);
    drop(handshaking);
    let config = runtime.config.load_full();
    preface.head.connection =
        crate::client::connection(peer, &preface.head.headers, &config.trusted_proxies);
    let progress = Arc::new(WriteProgress::new(runtime.metrics.clone()));
    if !admin
        && !preface.head.path.starts_with("/internal/")
        && !preface.head.path.starts_with("/hls/")
        && !is_metadata_path(&preface.head.path)
        && (preface.head.method == Method::PUT || preface.head.method.as_str() == "SOURCE")
        && preface.head.framing == Framing::Raw
    {
        drop(preface.replay);
        return ingest::raw(
            PrefixIo::new(preface.body, socket, progress),
            preface.head,
            runtime,
            config,
        )
        .await;
    }
    drop(preface.body);
    let head = Arc::new(preface.head);
    let observation: Observation = Arc::new(Mutex::new(None));
    // One HTTP request per connection. Take the snapshot out of the service so a
    // long-lived audio response cannot retain an obsolete MMDB/configuration.
    let request_config = Arc::new(Mutex::new(Some(config)));
    let service = service_fn({
        let runtime = runtime.clone();
        let head = head.clone();
        let observation = observation.clone();
        let progress = progress.clone();
        move |request: hyper::Request<Incoming>| {
            let config = request_config.lock().ok().and_then(|mut c| c.take());
            let runtime = runtime.clone();
            let head = head.clone();
            let observation = observation.clone();
            let progress = progress.clone();
            async move {
                Ok::<_, Infallible>(match config {
                    Some(config) => {
                        let custom = (!admin).then(|| config.clone());
                        let mut response = route(
                            request,
                            head.clone(),
                            admin,
                            runtime,
                            observation,
                            progress,
                            config,
                        )
                        .await;
                        // Only the public listener carries operator-defined headers.
                        if let Some(custom) = custom {
                            custom.apply_headers(&head.method, &head.path, response.headers_mut());
                        }
                        response
                    }
                    None => error_response(&Error::StateUnavailable, &runtime.metrics),
                })
            }
        }
    });
    let io = TokioIo::new(PrefixIo::new(preface.replay, socket, progress.clone()));
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(false)
        .max_buf_size(HEADER_BYTES)
        .max_header_size(HEADER_BYTES)
        .max_headers(MAX_HEADERS)
        .header_read_timeout(Duration::from_millis(runtime.limits.header_timeout_ms))
        .timer(TokioTimer::new())
        .writev(true);
    let connection = builder.serve_connection(io, service);
    tokio::pin!(connection);
    let mut monitor_tick = interval(Duration::from_millis(50));
    monitor_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=runtime.shutdown.cancelled()=>{stop_observer(&observation,DisconnectReason::Shutdown);return Ok(());},
            result=&mut connection=>return result.map_err(Into::into),
            _=monitor_tick.tick()=>{
                let monitor=observation.lock().ok().and_then(|value|value.clone());
                if let Some(monitor)=monitor && let Some(reason)=monitor.check() {monitor.stop(reason);return Ok(());}
                if progress.stalled(runtime.limits.write_timeout_ms){stop_observer(&observation,DisconnectReason::WriteStall);return Ok(());}
            }
        }
    }
}

/// Listener admission by runtime bans, `[access]` TOML rules and then the rules file.
/// `mount_path` is what the rules file sees as `mount`.
/// `Ok` carries a session limit set by a `limit` rule.
fn access_response(
    head: &Head,
    runtime: &Runtime,
    mount: Option<&crate::access::Policy>,
    mount_path: &str,
    kind: crate::rules::Kind,
    config: &crate::reload::Snapshot,
) -> Result<Option<Duration>, Box<Response<HttpBody>>> {
    let ua = head.headers.get("user-agent").and_then(|v| v.to_str().ok());
    let banned = head
        .connection
        .client_ip
        .is_some_and(|ip| runtime.bans.is_banned(ip, std::time::Instant::now()));
    let reason = match head.connection.client_ip {
        // A runtime ban refuses the address before any other rule is evaluated.
        Some(_) if banned => Some(crate::access::Denial::IpBanned),
        Some(ip) => config.access.evaluate(ip, ua, mount).err(),
        None => Some(crate::access::Denial::IpNotAllowed),
    };
    let Some(reason) = reason else {
        return rules_response(head, runtime, mount_path, kind, config);
    };
    use crate::access::Denial;
    let counter = match reason {
        Denial::IpBanned => &runtime.metrics.listener_banned,
        Denial::AsnDenied | Denial::AsnNotAllowed | Denial::AsnLookupError => {
            &runtime.metrics.listener_access_denied_asn
        }
        Denial::IpDenied | Denial::IpNotAllowed => &runtime.metrics.listener_access_denied_ip,
        Denial::UserAgentDenied | Denial::UserAgentNotAllowed => {
            &runtime.metrics.listener_access_denied_user_agent
        }
        _ => &runtime.metrics.listener_access_denied_geo,
    };
    crate::observability::add(counter, 1);
    tracing::debug!(requested_mount = %head.path, ?reason, "listener access rejected");
    Err(Box::new(forbidden(head)))
}

fn forbidden(head: &Head) -> Response<HttpBody> {
    finite(
        StatusCode::FORBIDDEN,
        if head.method == Method::HEAD {
            ""
        } else {
            "Forbidden\n"
        },
    )
}

/// What the rules file sees of the running server: counted only when a rule reaches it.
pub(crate) struct LiveView<'a> {
    pub runtime: &'a Runtime,
    pub ip: std::net::IpAddr,
    pub mount: &'a str,
    pub windows: &'a [u32],
    pub rates: [u64; crate::rules::rates_capacity()],
}
impl crate::rules::Live for LiveView<'_> {
    fn ip_rate(&self, window: u32) -> u64 {
        self.windows
            .iter()
            .position(|w| *w == window)
            .map_or(1, |slot| self.rates[slot])
    }
    fn ip_listeners(&self) -> u64 {
        self.runtime.ip_limits.held(self.ip) as u64
    }
    fn mount_listeners(&self) -> u64 {
        self.runtime
            .mount(self.mount)
            .ok()
            .flatten()
            .map_or(0, |m| m.listener_count() as u64)
    }
    fn server_listeners(&self) -> u64 {
        self.runtime
            .metrics
            .active_listeners
            .load(Ordering::Relaxed)
    }
    fn unix_time(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64)
    }
}

/// The rules file's listener decision. `Ok` lets the request continue, with any session limit.
fn rules_response(
    head: &Head,
    runtime: &Runtime,
    mount: &str,
    kind: crate::rules::Kind,
    config: &crate::reload::Snapshot,
) -> Result<Option<Duration>, Box<Response<HttpBody>>> {
    let (Some(rules), Some(ip)) = (config.rules.as_ref(), head.connection.client_ip) else {
        return Ok(None);
    };
    let started = std::time::Instant::now();
    let rates = if rules.rate_windows.is_empty() {
        [1; crate::rules::rates_capacity()]
    } else {
        runtime.rule_rates.hit(ip, &rules.rate_windows, started)
    };
    let live = LiveView {
        runtime,
        ip,
        mount,
        windows: &rules.rate_windows,
        rates,
    };
    let visit = crate::rules::Visit {
        ip,
        mount,
        kind,
        headers: &head.headers,
        query: &head.query,
    };
    let request = crate::rules::Request::new(visit, &config.access, &live);
    let outcome = rules.listener.evaluate(&request, |_, _| {});
    let metrics = &runtime.metrics;
    crate::observability::add(&metrics.rules_evaluations, 1);
    crate::observability::add(
        &metrics.rules_evaluation_nanoseconds,
        u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
    );
    crate::observability::add(&metrics.rules_logged, u64::from(outcome.logged));
    match outcome.verdict {
        crate::rules::Verdict::Allow(_) => {
            if outcome.limit.is_some() {
                crate::observability::add(&metrics.rules_listener_limited, 1);
            }
            return Ok(outcome.limit.map(|(cap, _)| cap));
        }
        crate::rules::Verdict::Send(rule, target) => {
            crate::observability::add(&metrics.rules_listener_sent, 1);
            tracing::debug!(requested_mount = %head.path, remote_ip = %ip, target, rule = %rule.display(), "listener sent elsewhere by rules file");
            let mut response = finite(StatusCode::FOUND, "");
            if let Ok(location) = http::HeaderValue::from_str(target) {
                response
                    .headers_mut()
                    .insert(http::header::LOCATION, location);
            }
            response
                .headers_mut()
                .insert("cache-control", http::HeaderValue::from_static("no-store"));
            return Err(Box::new(response));
        }
        crate::rules::Verdict::Ban(rule, ttl) => {
            crate::observability::add(&metrics.rules_listener_banned, 1);
            ban_from_rule(runtime, ip, ttl, &rule.display());
        }
        _ => crate::observability::add(&metrics.rules_listener_denied, 1),
    }
    tracing::debug!(requested_mount = %head.path, remote_ip = %ip, decision = %outcome.describe(), "listener refused by rules file");
    Err(Box::new(forbidden(head)))
}

/// A `ban` rule matched: ban the address and disconnect its current listeners.
fn ban_from_rule(runtime: &Runtime, ip: std::net::IpAddr, ttl: Duration, rule: &str) {
    let text = crate::client::canonical_ip(ip).to_string();
    let mut reason = format!("rule {rule}");
    reason.truncate(crate::bans::MAX_REASON_BYTES);
    match runtime
        .bans
        .add(&text, ttl, Some(reason), std::time::Instant::now())
    {
        Ok(network) => {
            let kicked: usize = runtime.all_mounts().map_or(0, |mounts| {
                mounts
                    .iter()
                    .map(|m| m.disconnect_listeners_from(&network))
                    .sum()
            });
            tracing::info!(ban = %text, ttl_seconds = ttl.as_secs(), rule, kicked_listeners = kicked, "listener banned by rules file");
        }
        Err(error) => {
            tracing::warn!(ban = %text, rule, %error, "rules file could not add a ban; the request is still refused");
        }
    }
}

/// Download lists that rules files load from URLs. Requests never wait on this.
async fn supervise_lists(runtime: Arc<Runtime>, own: [SocketAddr; 2]) -> Result<(), Error> {
    const PARALLEL: usize = 4;
    let mut transport: Option<Arc<crate::relay::transport::Transport>> = None;
    let mut transport_failed = false;
    let mut downloads = JoinSet::new();
    let mut tick = interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let remotes: Vec<_> = runtime
            .config
            .load()
            .rules
            .as_ref()
            .map(|r| r.lists.iter().filter_map(|l| l.remote.clone()).collect())
            .unwrap_or_default();
        if !remotes.is_empty() && transport.is_none() && !transport_failed {
            match crate::relay::transport::Transport::new() {
                Ok(created) => transport = Some(Arc::new(created)),
                Err(error) => {
                    transport_failed = true;
                    tracing::warn!(%error, "cannot download rules lists from URLs");
                }
            }
        }
        if let Some(transport) = &transport {
            let now = std::time::Instant::now();
            for remote in remotes {
                if downloads.len() >= PARALLEL {
                    break;
                }
                if !remote.claim(now) {
                    continue;
                }
                let transport = transport.clone();
                let metrics = runtime.metrics.clone();
                downloads.spawn(async move {
                    let download = remote.download(&transport, own).await;
                    let applied = remote.apply(download, std::time::Instant::now());
                    crate::observability::add(&metrics.rules_list_fetches, 1);
                    match applied {
                        crate::rules::lists::Applied::Failed => {
                            crate::observability::add(&metrics.rules_list_fetch_failures, 1)
                        }
                        crate::rules::lists::Applied::Rejected => {
                            crate::observability::add(&metrics.rules_list_rejected, 1)
                        }
                        _ => {}
                    }
                });
            }
        }
        while downloads.try_join_next().is_some() {}
        tokio::select! {
            biased;
            _ = runtime.shutdown.cancelled() => break,
            _ = tick.tick() => {},
        }
    }
    downloads.abort_all();
    Ok(())
}

fn stop_observer(observation: &Observation, reason: DisconnectReason) {
    if let Ok(value) = observation.lock()
        && let Some(monitor) = value.as_ref()
    {
        monitor.stop(reason);
    }
}

async fn route(
    request: hyper::Request<Incoming>,
    head: Arc<Head>,
    admin: bool,
    runtime: Arc<Runtime>,
    observation: Observation,
    progress: Arc<WriteProgress>,
    config: Arc<crate::reload::Snapshot>,
) -> Response<HttpBody> {
    // The console lives at /console (its old /ui address redirects there); the
    // public status page, when enabled, answers at the root.
    if head.path == "/console"
        || head.path.starts_with("/console/")
        || head.path == "/ui"
        || head.path.starts_with("/ui/")
        || (head.path == "/"
            && head.method == Method::GET
            && config.ui.as_ref().is_some_and(|ui| ui.serves_public_page()))
    {
        return crate::ui::route(request, &head, &runtime, !admin).await;
    }
    // Source-authenticated metadata lives on the streaming listener, separately
    // from the management-token API on the administration listener.
    if !admin && is_metadata_path(&head.path) {
        if head.method != Method::GET {
            return method_not_allowed("GET");
        }
        if head.framing != Framing::Raw && head.framing != Framing::Length(0) {
            return error_response(&Error::MalformedRequest, &runtime.metrics);
        }
        return metadata_update(&head, &runtime, &config);
    }
    if !admin
        && config.icecast_admin.is_some()
        && let Some(route) = crate::icecast_admin::route_for(&head.path)
    {
        return crate::icecast_admin::handle(route, &head, &runtime, &config);
    }
    if !admin && head.path == "/api/streams" {
        if head.method != Method::GET {
            return method_not_allowed("GET");
        }
        if head.framing != Framing::Raw && head.framing != Framing::Length(0) {
            return error_response(&Error::MalformedRequest, &runtime.metrics);
        }
        return crate::replica::list(&head, &runtime, &config);
    }
    if admin && (head.path == "/api" || head.path.starts_with("/api/")) {
        return crate::management::route(&head, &runtime, &config);
    }
    if head.path.starts_with("/hls/") || head.path.starts_with("/internal/") {
        if !admin
            && head.path.starts_with("/hls/")
            && matches!(head.method, Method::GET | Method::HEAD)
            && let Err(response) = access_response(
                &head,
                &runtime,
                None,
                &head.path.split('/').take(3).collect::<Vec<_>>().join("/"),
                crate::rules::Kind::Hls,
                &config,
            )
        {
            return *response;
        }
        if !admin
            && head.path.starts_with("/hls/")
            && matches!(head.method, Method::GET | Method::HEAD)
            && hls_revoked(&head, &runtime, &config)
        {
            crate::observability::add(&runtime.metrics.hls_signed_auth_denied, 1);
            return signed_auth_denied(&head);
        }
        let credential = config.hls_credential.clone();

        return match runtime.hls() {
            Some(hls) => {
                hls.route(request, &head, admin, &progress, credential, &config)
                    .await
            }
            None => error_response(&Error::NotFound, &runtime.metrics),
        };
    }
    if admin {
        if head.method != Method::GET && head.method != Method::HEAD {
            return method_not_allowed("GET, HEAD");
        }
        if head.framing != Framing::Raw && head.framing != Framing::Length(0) {
            return error_response(&Error::MalformedRequest, &runtime.metrics);
        }
        let ready = !runtime.shutdown.is_cancelled() && !runtime.lifecycle.is_draining();
        let mut response = match head.path.as_str() {
            "/health/live" => finite(StatusCode::OK, "live\n"),
            "/health/ready" if ready => finite(StatusCode::OK, "ready\n"),
            "/health/ready"
                if runtime.lifecycle.is_draining() && !runtime.shutdown.is_cancelled() =>
            {
                finite(
                    StatusCode::SERVICE_UNAVAILABLE,
                    Error::ServerDraining.public_message(),
                )
            }
            "/health/ready" => error_response(&Error::ShuttingDown, &runtime.metrics),
            "/metrics" => {
                let mut response = finite(StatusCode::OK, runtime.metrics.render(ready));
                response.headers_mut().insert(
                    CONTENT_TYPE,
                    http::HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
                );
                response
            }
            _ => error_response(&Error::NotFound, &runtime.metrics),
        };
        if head.method == Method::HEAD {
            *response.body_mut() = Full::new(Bytes::new()).boxed_unsync();
        }
        return response;
    }
    if head.method == Method::PUT {
        return match ingest::framed(request.into_body(), &head, &runtime, config).await {
            Ok(()) => finite(StatusCode::OK, Bytes::new()),
            Err(error) => error_response(&error, &runtime.metrics),
        };
    }
    if head.method != Method::GET && head.method != Method::HEAD {
        return method_not_allowed("GET, HEAD, PUT, SOURCE");
    }
    if head.framing != Framing::Raw && head.framing != Framing::Length(0) {
        return error_response(&Error::MalformedRequest, &runtime.metrics);
    }
    // A mount that is literally named like a playlist keeps winning over the suffix rule.
    if let Some((base, format)) = crate::playlist::split(&head.path)
        && !config.mounts.contains_key(&head.path)
        && !matches!(runtime.mount(&head.path), Ok(Some(_)))
    {
        return playlist_response(&head, base, format, &runtime, &config);
    }
    let requested = config.mounts.get(&head.path);
    let dynamic = if requested.is_none() {
        match runtime.mount(&head.path) {
            Ok(Some(mount)) => Some(mount),
            Ok(None) => return error_response(&Error::NotFound, &runtime.metrics),
            Err(error) => return error_response(&error, &runtime.metrics),
        }
    } else {
        None
    };
    // GET drain precedence remains authoritative; HEAD remains metadata-only during drain.
    if head.method == Method::GET
        && let Err(error) = runtime.lifecycle.admit()
    {
        return error_response(&error, &runtime.metrics);
    }
    let session_limit = match access_response(
        &head,
        &runtime,
        requested.map(|s| &s.access),
        &head.path,
        crate::rules::Kind::Stream,
        &config,
    ) {
        Ok(limit) => limit,
        Err(response) => return *response,
    };
    if let Some(settings) = requested {
        match settings
            .listener_auth
            .verify(&head.path, &head.query, head.connection.client_ip)
        {
            Err(()) => {
                crate::observability::add(&runtime.metrics.listener_signed_auth_denied, 1);
                return signed_auth_denied(&head);
            }
            Ok(Some(grant)) if link_revoked(&runtime, &grant) => {
                return signed_auth_denied(&head);
            }
            Ok(_) => {}
        }
    }
    if head.method == Method::GET
        && requested.is_some()
        && let Some(response) = crate::replica::redirect(&head, &runtime, &config, false)
    {
        return response;
    }
    let icy = head
        .headers
        .get("icy-metadata")
        .is_some_and(|value| value.as_bytes() == b"1");
    let (body, headers) = if head.method == Method::HEAD {
        match dynamic
            .as_ref()
            .map_or_else(|| config.routes.metadata(&head.path), |m| m.metadata())
        {
            Ok(headers) => (Full::new(Bytes::new()).boxed_unsync(), headers),
            Err(error) => return error_response(&error, &runtime.metrics),
        }
    } else {
        // One address may only hold so many listeners, in total and on this mount.
        let ip_permit = match head.connection.client_ip {
            Some(ip) => match runtime.ip_limits.acquire_tracked(
                ip,
                config.access.global.listeners_per_ip(),
                requested.map(|s| (head.path.as_str(), s.access.listeners_per_ip())),
                config.rules.as_ref().is_some_and(|r| r.needs_ip_listeners),
            ) {
                Ok(permit) => permit,
                Err(()) => {
                    crate::observability::add(&runtime.metrics.listener_per_ip_rejected, 1);
                    return finite(
                        StatusCode::TOO_MANY_REQUESTS,
                        "Too many connections from your address\n",
                    );
                }
            },
            None => None,
        };
        // Asked before admission, so a listener holds no audio while the answer is
        // pending. Dropping the session reports the departure, also if admission fails.
        let session = match requested.and_then(|s| s.listener_auth.url()) {
            Some(auth) => match auth.admit(url_listener(&head, &runtime)).await {
                Ok(session) => Some(session),
                Err(refusal) => return url_auth_refused(&runtime, refusal),
            },
            None => None,
        };
        let admission = if let Some(mount) = &dynamic {
            mount.listener_with_context(
                &runtime.listeners,
                head.connection.clone(),
                progress.bytes.clone(),
                icy,
                &head.path,
            )
        } else {
            let relay = config.relays.get(&head.path).filter(|r| r.on_demand());
            if let Some(relay) = relay
                && let Err(error) = relay.wake(&runtime)
            {
                return error_response(&error, &runtime.metrics);
            }
            let deadline = relay.map(|r| tokio::time::Instant::now() + r.wake_wait());
            loop {
                let result = config.routes.listener(
                    &head.path,
                    &runtime.listeners,
                    head.connection.clone(),
                    progress.bytes.clone(),
                    icy,
                );
                match deadline {
                    Some(deadline)
                        if matches!(result, Err(Error::NotFound))
                            && tokio::time::Instant::now() < deadline
                            && !runtime.shutdown.is_cancelled() =>
                    {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    _ => break result,
                }
            }
        };
        let lease = match admission {
            Ok(lease) => lease,
            Err(error) => {
                if matches!(
                    error,
                    Error::CapacityExhausted | Error::ListenerLimitReached
                ) && requested.is_some()
                    && let Some(response) = crate::replica::redirect(&head, &runtime, &config, true)
                {
                    return response;
                }
                return error_response(&error, &runtime.metrics);
            }
        };
        let media = lease.generation.metadata.media;
        if let Ok(mut counter) = progress.mount_bytes.lock() {
            *counter = Some(lease.serving_bytes());
        }
        let mut headers = lease.generation.metadata.headers.clone();
        headers.insert(
            CONTENT_TYPE,
            http::HeaderValue::from_static(media.content_type()),
        );
        progress.listener.store(true, Ordering::Relaxed);
        let session_limit = match &session {
            Some(session) => {
                lease.record.set_client(session.client);
                session_limit.into_iter().chain(session.time_limit).min()
            }
            None => session_limit,
        };
        let body = AudioBody::new(
            lease,
            progress.gate.clone(),
            &observation,
            icy && media.supports_icy(),
            runtime.clone(),
            progress.clone(),
            requested,
        )
        .hold(ip_permit)
        .authenticated(session)
        .cap(session_limit)
        .boxed_unsync();
        (body, headers)
    };
    let mut response = Response::new(body);
    // HTTP/1.0 makes the unknown-length body close-delimited, without chunk markers.
    *response.version_mut() = Version::HTTP_10;
    *response.headers_mut() = headers;
    response
        .headers_mut()
        .insert(CONNECTION, http::HeaderValue::from_static("close"));
    response.headers_mut().insert(
        "cache-control",
        http::HeaderValue::from_static("no-cache, no-store"),
    );
    if icy
        && response.headers().get(CONTENT_TYPE).is_some_and(|value| {
            matches!(
                value.as_bytes(),
                b"audio/mpeg" | b"audio/aac" | b"audio/aacp"
            )
        })
    {
        response
            .headers_mut()
            .insert("icy-metaint", http::HeaderValue::from_static("16000"));
    }
    response
        .headers_mut()
        .insert("server", http::HeaderValue::from_static("Quikcast"));
    response
}

fn playlist_response(
    head: &Head,
    base: &str,
    format: crate::playlist::Format,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Response<HttpBody> {
    match runtime.mount(base) {
        Ok(Some(_)) => {}
        Ok(None) => return error_response(&Error::NotFound, &runtime.metrics),
        Err(error) => return error_response(&error, &runtime.metrics),
    }
    let settings = config.mounts.get(base);
    if let Err(response) = access_response(
        head,
        runtime,
        settings.map(|s| &s.access),
        base,
        crate::rules::Kind::Playlist,
        config,
    ) {
        return *response;
    }
    // The signature covers the mount, so the same grant opens the playlist and the stream.
    let grant = match settings.map(|s| {
        s.listener_auth
            .verify(base, &head.query, head.connection.client_ip)
    }) {
        Some(Err(())) => {
            crate::observability::add(&runtime.metrics.listener_signed_auth_denied, 1);
            return signed_auth_denied(head);
        }
        Some(Ok(Some(grant))) if link_revoked(runtime, &grant) => {
            return signed_auth_denied(head);
        }
        Some(Ok(Some(grant))) => grant.query,
        // The application may read a token from the query, so the stream URL keeps it.
        _ if settings.is_some_and(|s| s.listener_auth.url().is_some()) => head.query.clone(),
        _ => String::new(),
    };
    let https = crate::playlist::reached_over_https(
        head.connection.remote_address,
        &head.headers,
        &config.trusted_proxies,
        config.tls.is_some(),
    );
    let Some(body) = crate::playlist::render(format, base, &grant, &head.headers, https) else {
        return error_response(&Error::MalformedRequest, &runtime.metrics);
    };
    let mut response = finite(StatusCode::OK, body);
    if head.method == Method::HEAD {
        *response.body_mut() = Full::new(Bytes::new()).boxed_unsync();
    }
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static(format.content_type()),
    );
    headers.insert("cache-control", http::HeaderValue::from_static("no-store"));
    headers.insert("server", http::HeaderValue::from_static("Quikcast"));
    response
}

/// `/api/metadata` plus the Icecast 2 admin names (`/admin/metadata`, and the legacy
/// `/admin/metadata.xsl`) that Liquidsoap and most encoders send title updates to.
fn is_metadata_path(path: &str) -> bool {
    matches!(
        path,
        "/api/metadata" | "/admin/metadata" | "/admin/metadata.xsl"
    )
}

fn metadata_update(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Response<HttpBody> {
    let result = (|| {
        let update = crate::icy::Update::parse(&head.query, |mount| {
            config
                .mounts
                .get(mount)
                .and_then(|settings| settings.charset)
        })?;
        let mount = runtime.mount(&update.mount)?.ok_or(Error::NotFound)?;
        let credential = config
            .mounts
            .get(&update.mount)
            .map(|s| &s.credential)
            .or(config.source_credential.as_ref())
            .ok_or(Error::Unauthorized)?;
        // Counted apart from encoder logins, so a title script with an old password cannot
        // keep the encoder itself from reconnecting.
        let scope = crate::ingest::login_scope(config, &update.mount);
        let source =
            crate::ingest::login(head, runtime, config, credential, &format!("title {scope}"));
        if let Err(error) = source {
            // The admin login has one budget across every route that accepts it.
            match &config.icecast_admin {
                Some(admin) if admin.names_user(head.headers.get("authorization")) => {
                    runtime.admin_failures.login("", head, config, admin)?;
                }
                _ => return Err(error),
            }
        }
        mount.update_title(update.block)
    })();
    match result {
        Err(error) => error_response(&error, &runtime.metrics),
        Ok(()) => {
            let mut response = finite(
                StatusCode::OK,
                "<?xml version=\"1.0\"?>\n<iceresponse><message>Metadata update successful</message><return>1</return></iceresponse>\n",
            );
            response.headers_mut().insert(
                CONTENT_TYPE,
                http::HeaderValue::from_static("text/xml; charset=utf-8"),
            );
            response
        }
    }
}

fn method_not_allowed(allow: &'static str) -> Response<HttpBody> {
    let mut response = finite(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed\n");
    response
        .headers_mut()
        .insert("allow", http::HeaderValue::from_static(allow));
    response
}

struct ConnectionCount(Arc<Metrics>);
impl Drop for ConnectionCount {
    fn drop(&mut self) {
        self.0.active_connections.fetch_sub(1, Ordering::Relaxed);
    }
}
struct HandshakeCount(Arc<Metrics>);
impl Drop for HandshakeCount {
    fn drop(&mut self) {
        self.0.active_handshakes.fetch_sub(1, Ordering::Relaxed);
    }
}

struct RelayWorker {
    relay: Arc<crate::relay::Relay>,
    task: Option<tokio::task::JoinHandle<Result<(), Error>>>,
}
impl Drop for RelayWorker {
    fn drop(&mut self) {
        self.relay.retire();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Reconcile by mount identity, with at most sixteen workers. Retire and join ALL
/// obsolete workers before creating successors; reservations never overlap.
async fn supervise_relays(runtime: Arc<Runtime>, own: [SocketAddr; 2]) -> Result<(), Error> {
    let mut workers: HashMap<String, RelayWorker> = HashMap::new();
    let mut reap = interval(Duration::from_secs(1));
    reap.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let config = runtime.config.load_full();
        let obsolete: Vec<_> = workers
            .iter()
            .filter(|(path, worker)| {
                config
                    .relays
                    .get(*path)
                    .is_none_or(|r| !Arc::ptr_eq(r, &worker.relay))
            })
            .map(|(path, _)| path.clone())
            .collect();
        for path in obsolete {
            if let Some(mut worker) = workers.remove(&path) {
                worker.relay.retire();
                if let Some(task) = worker.task.take() {
                    log_completion(task.await);
                }
            }
        }
        if runtime.shutdown.is_cancelled() {
            break;
        }
        if config.generation != runtime.config.load().generation {
            continue;
        }
        for (path, relay) in &config.relays {
            if !workers.contains_key(path) {
                workers.insert(
                    path.clone(),
                    RelayWorker {
                        relay: relay.clone(),
                        task: Some(tokio::spawn(
                            relay.clone().run(
                                runtime.clone(),
                                config
                                    .relay_transport
                                    .clone()
                                    .ok_or(Error::StateUnavailable)?,
                                own,
                            ),
                        )),
                    },
                );
            }
        }
        for worker in workers.values_mut() {
            if worker.task.as_ref().is_some_and(|task| task.is_finished())
                && let Some(task) = worker.task.take()
            {
                log_completion(task.await);
            }
        }
        if config.relays.values().any(|relay| relay.on_demand())
            && let Ok(mounts) = runtime.all_mounts()
        {
            for (path, relay) in &config.relays {
                if relay.on_demand() {
                    let listeners = mounts.iter().map(|m| m.listeners_requesting(path)).sum();
                    relay.idle_check(listeners, &runtime);
                }
            }
        }
        // Never pin obsolete admission data/MMDB across a supervisor wait.
        drop(config);
        tokio::select! {
            biased;
            _=runtime.shutdown.cancelled()=>break,
            _=runtime.config_changed.notified()=>{},
            _=reap.tick()=>{},
        }
    }
    for (_, mut worker) in workers {
        worker.relay.retire();
        if let Some(task) = worker.task.take() {
            log_completion(task.await);
        }
    }
    Ok(())
}

/// What the authentication URL is told about this request.
fn url_listener<'a>(head: &'a Head, runtime: &Runtime) -> crate::url_auth::Listener<'a> {
    let text = |name: &str| head.headers.get(name).and_then(|v| v.to_str().ok());
    let host = text("host").unwrap_or("localhost");
    // Drop the port, keeping a bracketed IPv6 address whole.
    let server = host
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(name, _)| name);
    let mount = if head.query.is_empty() {
        head.path.clone()
    } else {
        format!("{}?{}", head.path, head.query)
    };
    crate::url_auth::Listener {
        server,
        port: runtime.static_config.listen_port(),
        mount,
        authorization: head.headers.get("authorization"),
        ip: head.connection.client_ip,
        agent: text("user-agent").unwrap_or(""),
    }
}

fn url_auth_refused(runtime: &Runtime, refusal: crate::url_auth::Refusal) -> Response<HttpBody> {
    use crate::url_auth::Refusal;
    crate::observability::add(&runtime.metrics.listener_url_auth_denied, 1);
    let mut response = match refusal {
        // A challenge lets players that support it ask for a user name and password.
        Refusal::Denied => {
            let mut response = finite(StatusCode::UNAUTHORIZED, "You need to authenticate\n");
            response.headers_mut().insert(
                http::header::WWW_AUTHENTICATE,
                http::HeaderValue::from_static("Basic realm=\"Quikcast\""),
            );
            response
        }
        Refusal::Unavailable => finite(
            StatusCode::SERVICE_UNAVAILABLE,
            "Listener authentication is unavailable\n",
        ),
    };
    response
        .headers_mut()
        .insert("cache-control", http::HeaderValue::from_static("no-store"));
    response
}

/// Uniform rejection, including body-free HEAD; never includes submitted query fields.
/// Whether a verified link has been revoked at runtime. Counts the refusal.
fn link_revoked(runtime: &Runtime, grant: &crate::listener_auth::Grant) -> bool {
    let revoked = runtime
        .revocations
        .is_revoked(&grant.signature, std::time::Instant::now());
    if revoked {
        crate::observability::add(&runtime.metrics.listener_link_revoked, 1);
    }
    revoked
}
/// Whether a request to a public HLS path carries a revoked link.
fn hls_revoked(head: &Head, runtime: &Runtime, config: &crate::reload::Snapshot) -> bool {
    let identity = head.path.split('/').take(3).collect::<Vec<_>>().join("/");
    config
        .hls_listener_auth
        .get(&identity)
        .and_then(|policy| {
            policy
                .verify(&identity, &head.query, head.connection.client_ip)
                .ok()
                .flatten()
        })
        .is_some_and(|grant| link_revoked(runtime, &grant))
}
pub(crate) fn signed_auth_denied(head: &Head) -> Response<HttpBody> {
    let mut response = finite(
        StatusCode::FORBIDDEN,
        if head.method == Method::HEAD {
            ""
        } else {
            "Forbidden\n"
        },
    );
    response
        .headers_mut()
        .insert("cache-control", http::HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn report_connection_future_memory() -> Result<(), Error> {
        let mut config = Config::default();
        config.mounts.push(crate::config::MountConfig {
            path: "/x.mp3".into(),
            fallback: None,
            username: "source".into(),
            secret: Some("0123456789abcdef".into()),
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
        let server = Server::new(config)?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let client = TcpStream::connect(listener.local_addr()?).await?;
        let (socket, _) = listener.accept().await?;
        let semaphore = Arc::new(Semaphore::new(1));
        let permit = semaphore
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let future = handle(
            socket,
            false,
            server.runtime,
            permit,
            ([127, 0, 0, 1], 1234).into(),
        );
        let size = std::mem::size_of_val(&future);
        println!("connection_future_bytes={size}");
        // Every accepted connection, listener included, holds this future for its lifetime.
        // A large local (e.g. a 16 KiB array in an inlined callee) once made it 18.7 KiB.
        assert!(size <= 4 * 1024, "connection future grew to {size} bytes");
        drop(future);
        drop(client);
        Ok(())
    }
}
