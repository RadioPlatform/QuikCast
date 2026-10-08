use crate::{
    config::{Config, HEADER_BYTES, Limits, MAX_HEADERS},
    error::{DisconnectReason, Error},
    ingest,
    listener::{AudioBody, Observation},
    metrics::Metrics,
    mounts::Mount,
    protocol::{self, Framing, Head},
    transport::{PrefixIo, WriteProgress},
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
    pub mounts: HashMap<String, Arc<Mount>>,
    pub(crate) fallback_routes: crate::fallback::Routes,
    pub(crate) relays: std::collections::BTreeMap<String, Arc<crate::relay::Relay>>,
    relay_transport: Option<Arc<crate::relay::transport::Transport>>,
    pub hls: Option<crate::hls::Hls>,
    pub limits: Limits,
    pub metrics: Arc<Metrics>,
    pub shutdown: CancellationToken,
    pub(crate) lifecycle: Arc<crate::lifecycle::Lifecycle>,
    listeners: Arc<Semaphore>,
    pub(crate) management: Option<crate::auth::Bearer>,
    pub(crate) trusted_proxies: Vec<crate::client::Network>,
    pub(crate) access: crate::access::Access,
    pub(crate) started: std::time::Instant,
    pub(crate) started_at: u64,
}
pub struct Server {
    listen: SocketAddr,
    admin_listen: SocketAddr,
    pub(crate) runtime: Arc<Runtime>,
}
pub struct BoundServer {
    public: TcpListener,
    admin: TcpListener,
    runtime: Arc<Runtime>,
}

impl Server {
    /// Synchronous startup preparation: reads bounded secret files before entering Tokio.
    pub fn new(config: Config) -> Result<Self, Error> {
        config.validate()?;
        let access = crate::access::Access::build(&config)?;
        let management = config
            .management
            .as_ref()
            .map(|m| m.credential())
            .transpose()?;
        let trusted_proxies = config
            .trusted_proxies
            .iter()
            .map(|p| crate::client::Network::parse(p))
            .collect::<Result<Vec<_>, _>>()?;
        let metrics = Arc::new(Metrics::default());
        let lifecycle = Arc::new(crate::lifecycle::Lifecycle::default());
        let mut mounts = HashMap::with_capacity(config.mounts.len());
        for mount in &config.mounts {
            let mut configured = Mount::new(
                mount.path.clone(),
                mount.credential()?,
                {
                    let mut limits = config.limits.clone();
                    if let Some(limit) = mount.listener_limit {
                        limits.listeners_per_mount = limit;
                    }
                    limits
                },
                metrics.clone(),
                lifecycle.clone(),
            );
            configured.access = crate::access::Policy::build(
                mount.access.as_ref(),
                &format!("mounts[{}].access", mount.path),
            )?;
            configured.source_access = crate::source_access::SourcePolicy::build(
                mount.source_access.as_ref(),
                &mount.path,
            )?;
            configured.fallback = mount.fallback.clone();
            mounts.insert(mount.path.clone(), Arc::new(configured));
        }
        let fallback_routes = crate::fallback::Routes::new(&config.mounts, &mounts)?;
        let hls = config
            .hls
            .map(|config| crate::hls::Hls::new(config, metrics.clone(), lifecycle.clone()))
            .transpose()?;
        if let Some(hls) = &hls
            && mounts
                .values()
                .any(|mount| hls.shares_secret(&mount.credential))
        {
            return Err(Error::Configuration(
                "HLS and source scopes require different machine secrets",
            ));
        }
        let mut relays = std::collections::BTreeMap::new();
        for relay in config.relays {
            relays.insert(
                relay.mount.clone(),
                Arc::new(crate::relay::Relay::new(relay)?),
            );
        }
        let relay_transport = if relays.is_empty() {
            None
        } else {
            Some(Arc::new(crate::relay::transport::Transport::new()?))
        };
        let runtime = Arc::new(Runtime {
            relays,
            relay_transport,
            hls,
            mounts,
            fallback_routes,
            management,
            trusted_proxies,
            access,
            started: std::time::Instant::now(),
            started_at: crate::management::unix_ms(),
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
    pub fn metrics(&self) -> Arc<Metrics> {
        self.runtime.metrics.clone()
    }
    pub async fn bind(self) -> Result<BoundServer, Error> {
        Ok(BoundServer {
            public: TcpListener::bind(self.listen).await?,
            admin: TcpListener::bind(self.admin_listen).await?,
            runtime: self.runtime,
        })
    }
}

impl BoundServer {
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

    /// The caller owns this future. All connection tasks are bounded and reaped here.
    pub async fn run(self) -> Result<(), Error> {
        let connections = Arc::new(Semaphore::new(self.runtime.limits.max_connections));
        let handshakes = Arc::new(Semaphore::new(self.runtime.limits.max_handshakes));
        let mut tasks = JoinSet::new();
        let own = [self.public.local_addr()?, self.admin.local_addr()?];
        if let Some(transport) = &self.runtime.relay_transport {
            for relay in self.runtime.relays.values() {
                tasks.spawn(
                    relay
                        .clone()
                        .run(self.runtime.clone(), transport.clone(), own),
                );
            }
        }
        let mut accept_error = None;
        let mut maintenance = interval(Duration::from_secs(1));
        maintenance.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _=self.runtime.shutdown.cancelled()=>break,
                _=maintenance.tick()=>{if let Some(hls)=&self.runtime.hls && let Err(error)=hls.sweep(){tracing::error!(%error,"HLS maintenance failed");}},
                Some(result)=tasks.join_next(),if !tasks.is_empty()=>log_completion(result),
                result=self.public.accept()=>match result {
                    Ok((socket,peer))=>accept(socket,peer,false,&self.runtime,&connections,&handshakes,&mut tasks),
                    Err(error)=>{accept_error=Some(error);break;},
                },
                result=self.admin.accept()=>match result {
                    Ok((socket,peer))=>accept(socket,peer,true,&self.runtime,&connections,&handshakes,&mut tasks),
                    Err(error)=>{accept_error=Some(error);break;},
                },
            }
        }
        // Close listening descriptors immediately, rather than only when run() returns.
        drop(self.public);
        drop(self.admin);
        self.runtime.shutdown.cancel();
        for mount in self.runtime.mounts.values() {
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
        if let Some(hls) = &self.runtime.hls {
            hls.close();
        }
        if let Some(error) = accept_error {
            return Err(error.into());
        }
        Ok(())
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
        runtime
            .metrics
            .admission_rejections
            .fetch_add(1, Ordering::Relaxed);
        return;
    };
    let Ok(handshake) = handshakes.clone().try_acquire_owned() else {
        runtime
            .metrics
            .admission_rejections
            .fetch_add(1, Ordering::Relaxed);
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
    response
}

pub(crate) async fn write_error<W: tokio::io::AsyncWrite + Unpin>(
    io: &mut W,
    error: &Error,
    deadline: u64,
) -> Result<(), Error> {
    let body = error.public_message();
    let challenge = if matches!(error, Error::Unauthorized) {
        "WWW-Authenticate: Basic realm=\"Quikcast source\"\r\n"
    } else {
        ""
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
    preface.head.connection =
        crate::client::connection(peer, &preface.head.headers, &runtime.trusted_proxies);
    let progress = Arc::new(WriteProgress::new(runtime.metrics.clone()));
    if !admin
        && !preface.head.path.starts_with("/internal/")
        && !preface.head.path.starts_with("/hls/")
        && (preface.head.method == Method::PUT || preface.head.method.as_str() == "SOURCE")
        && preface.head.framing == Framing::Raw
    {
        drop(preface.replay);
        return ingest::raw(
            PrefixIo::new(preface.body, socket, progress),
            preface.head,
            runtime,
        )
        .await;
    }
    drop(preface.body);
    let head = Arc::new(preface.head);
    let observation: Observation = Arc::new(Mutex::new(None));
    let service = service_fn({
        let runtime = runtime.clone();
        let head = head.clone();
        let observation = observation.clone();
        let progress = progress.clone();
        move |request: hyper::Request<Incoming>| {
            let runtime = runtime.clone();
            let head = head.clone();
            let observation = observation.clone();
            let progress = progress.clone();
            async move {
                Ok::<_, Infallible>(
                    route(request, head, admin, runtime, observation, progress).await,
                )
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

fn access_response(
    head: &Head,
    runtime: &Runtime,
    mount: Option<&crate::access::Policy>,
) -> Option<Response<HttpBody>> {
    let ua = head.headers.get("user-agent").and_then(|v| v.to_str().ok());
    let reason = match head.connection.client_ip {
        Some(ip) => runtime.access.evaluate(ip, ua, mount).err()?,
        None => crate::access::Denial::IpNotAllowed,
    };
    use crate::access::Denial;
    let counter = match reason {
        Denial::IpDenied | Denial::IpNotAllowed => &runtime.metrics.listener_access_denied_ip,
        Denial::UserAgentDenied | Denial::UserAgentNotAllowed => {
            &runtime.metrics.listener_access_denied_user_agent
        }
        _ => &runtime.metrics.listener_access_denied_geo,
    };
    counter.fetch_add(1, Ordering::Relaxed);
    tracing::debug!(requested_mount = %head.path, ?reason, "listener access rejected");
    Some(finite(
        StatusCode::FORBIDDEN,
        if head.method == Method::HEAD {
            ""
        } else {
            "Forbidden\n"
        },
    ))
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
) -> Response<HttpBody> {
    if admin && (head.path == "/api" || head.path.starts_with("/api/")) {
        return crate::management::route(&head, &runtime);
    }
    if head.path.starts_with("/hls/") || head.path.starts_with("/internal/") {
        if !admin
            && head.path.starts_with("/hls/")
            && matches!(head.method, Method::GET | Method::HEAD)
            && let Some(response) = access_response(&head, &runtime, None)
        {
            return response;
        }
        return match &runtime.hls {
            Some(hls) => hls.route(request, &head, admin, &progress).await,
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
        return match ingest::framed(request.into_body(), &head, &runtime).await {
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
    if head.path == "/admin/metadata" {
        if head.method != Method::GET {
            return method_not_allowed("GET");
        }
        return metadata_update(&head, &runtime);
    }
    let Some(requested) = runtime.mounts.get(&head.path) else {
        return error_response(&Error::NotFound, &runtime.metrics);
    };
    // GET drain precedence remains authoritative; HEAD remains metadata-only during drain.
    if head.method == Method::GET
        && let Err(error) = runtime.lifecycle.admit()
    {
        return error_response(&error, &runtime.metrics);
    }
    if let Some(response) = access_response(&head, &runtime, Some(&requested.access)) {
        return response;
    }
    let icy = head
        .headers
        .get("icy-metadata")
        .is_some_and(|value| value.as_bytes() == b"1");
    let (body, headers) = if head.method == Method::HEAD {
        match runtime.fallback_routes.metadata(&head.path) {
            Ok(headers) => (Full::new(Bytes::new()).boxed_unsync(), headers),
            Err(error) => return error_response(&error, &runtime.metrics),
        }
    } else {
        let lease = match runtime.fallback_routes.listener(
            &head.path,
            &runtime.listeners,
            head.connection.clone(),
            progress.bytes.clone(),
            icy,
        ) {
            Ok(lease) => lease,
            Err(error) => return error_response(&error, &runtime.metrics),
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
        let body = AudioBody::new(
            lease,
            progress.gate.clone(),
            &observation,
            icy && media.supports_icy(),
        )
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

fn metadata_update(head: &Head, runtime: &Runtime) -> Response<HttpBody> {
    let result = (|| {
        let update = crate::icy::Update::parse(&head.query)?;
        let mount = runtime.mounts.get(&update.mount).ok_or(Error::NotFound)?;
        if !mount.credential.accepts(head.headers.get("authorization")) {
            return Err(Error::Unauthorized);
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
        assert!(size <= 64 * 1024);
        drop(future);
        drop(client);
        Ok(())
    }
}
