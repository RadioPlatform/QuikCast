//! Outbound HTTP framing is Hyper's responsibility. All connection/DNS drivers
//! run on Tokio and are owned by one attempt's bounded task scope.
use super::{
    Failure,
    config::{Endpoint, RelayConfig},
};
use crate::{
    config::{CHUNK_BYTES, HEADER_BYTES, MAX_HEADERS},
    error::Error,
};
use hickory_resolver::{
    Hosts, Resolver,
    config::{ResolveHosts, ResolverConfig, ResolverOpts},
    net::runtime::{RuntimeProvider, Spawn, TokioRuntimeProvider},
};
use http::{HeaderValue, Request};
use http_body_util::Empty;
use hyper_util::rt::TokioIo;
use std::{
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};

/// Attached to a successful response: the URL it finally came from (after any
/// redirects), whether the configured credentials were still being sent, and
/// whether the server that answered is on the public internet.
#[derive(Clone)]
pub(crate) struct Resolved {
    pub endpoint: Endpoint,
    pub authenticated: bool,
    pub public: bool,
}

/// Where a request may go. A configured upstream is trusted wherever the
/// operator pointed it, including a private network. But addresses an upstream
/// *tells* us to fetch (redirects, HLS playlist references) must not let a
/// public server steer Quikcast into the local network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    Trusted,
    PublicOnly,
}

/// Globally routable address: not loopback, private, link-local, unique-local,
/// carrier-grade NAT, multicast, unspecified or reserved.
pub(crate) fn is_public_address(address: SocketAddr) -> bool {
    match address.ip().to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_multicast()
                || a == 0
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19))
                || a >= 240)
        }
        IpAddr::V6(ip) => {
            let first = ip.segments()[0];
            !(ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_multicast()
                || first & 0xfe00 == 0xfc00
                || first & 0xffc0 == 0xfe80
                || first & 0xffc0 == 0xfec0)
        }
    }
}

/// Reads at most `limit` body bytes within `within`; more is a media failure.
pub(crate) async fn read_limited(
    mut body: hyper::body::Incoming,
    limit: usize,
    within: Duration,
) -> Result<bytes::Bytes, Failure> {
    use http_body_util::BodyExt;
    let read = async {
        let mut out = bytes::BytesMut::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|_| Failure::Framing)?;
            if let Ok(data) = frame.into_data() {
                if out.len() + data.len() > limit {
                    return Err(Failure::Media);
                }
                out.extend_from_slice(&data);
            }
        }
        Ok(out.freeze())
    };
    timeout(within, read)
        .await
        .map_err(|_| Failure::AudioTimeout)?
}

#[derive(Clone, Default)]
pub(crate) struct TaskScope {
    tasks: Arc<Mutex<JoinSet<()>>>,
    closed: Arc<AtomicBool>,
}
impl TaskScope {
    fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) -> Result<(), Failure> {
        let mut tasks = self.tasks.lock().map_err(|_| Failure::Internal)?;
        while tasks.try_join_next().is_some() {}
        if self.closed.load(Ordering::Acquire) || tasks.len() >= 16 {
            return Err(Failure::Capacity);
        }
        tasks.spawn(future);
        Ok(())
    }
    pub(crate) fn abort(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.abort_all();
        }
    }
    pub(crate) async fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let mut tasks = match self.tasks.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => return,
        };
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }
}
impl Drop for TaskScope {
    fn drop(&mut self) {
        // The attempt owner also joins on normal exits. Cancellation/abort cannot
        // leave drivers running, even if handles retained by a DNS future exist.
        if Arc::strong_count(&self.closed) == 1
            && let Ok(mut tasks) = self.tasks.lock()
        {
            tasks.abort_all();
        }
    }
}
impl Spawn for TaskScope {
    fn spawn_bg(&mut self, future: impl Future<Output = ()> + Send + 'static) {
        let _ = self.spawn(future);
    }
}
#[derive(Clone)]
struct DnsRuntime {
    tasks: TaskScope,
    io: TokioRuntimeProvider,
}
impl RuntimeProvider for DnsRuntime {
    type Handle = TaskScope;
    type Timer = <TokioRuntimeProvider as RuntimeProvider>::Timer;
    type Udp = <TokioRuntimeProvider as RuntimeProvider>::Udp;
    type Tcp = <TokioRuntimeProvider as RuntimeProvider>::Tcp;
    fn create_handle(&self) -> Self::Handle {
        self.tasks.clone()
    }
    fn connect_tcp(
        &self,
        address: SocketAddr,
        bind: Option<SocketAddr>,
        wait: Option<Duration>,
    ) -> Pin<Box<dyn Send + Future<Output = io::Result<Self::Tcp>>>> {
        self.io.connect_tcp(address, bind, wait)
    }
    fn bind_udp(
        &self,
        local: SocketAddr,
        remote: SocketAddr,
    ) -> Pin<Box<dyn Send + Future<Output = io::Result<Self::Udp>>>> {
        self.io.bind_udp(local, remote)
    }
}
trait RelayIo: AsyncRead + AsyncWrite {}
impl<T: AsyncRead + AsyncWrite> RelayIo for T {}

/// SHOUTcast v1 servers answer `ICY 200 OK`, which Hyper's HTTP parser rejects.
/// This wrapper rewrites exactly that status-line prefix to `HTTP/1.0 ` and
/// passes every other byte, in both directions, through untouched. The rewrite
/// only looks at the first four bytes the upstream sends.
struct IcyStatus<T> {
    inner: T,
    detecting: bool,
    seen: Vec<u8>,
    head: Vec<u8>,
    head_pos: usize,
}
impl<T> IcyStatus<T> {
    fn new(inner: T) -> Self {
        Self {
            inner,
            detecting: true,
            seen: Vec::with_capacity(4),
            head: Vec::new(),
            head_pos: 0,
        }
    }
}
impl<T: AsyncRead + Unpin> AsyncRead for IcyStatus<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        loop {
            if this.head_pos < this.head.len() {
                let n = (this.head.len() - this.head_pos).min(buf.remaining());
                buf.put_slice(&this.head[this.head_pos..this.head_pos + n]);
                this.head_pos += n;
                return Poll::Ready(Ok(()));
            }
            if !this.detecting {
                return Pin::new(&mut this.inner).poll_read(cx, buf);
            }
            // Read as much as the caller can take, exactly as the inner stream
            // would have delivered it, so only the status-line prefix changes.
            let mut scratch = vec![0u8; buf.remaining().clamp(4, 8192)];
            let mut read = ReadBuf::new(&mut scratch);
            match Pin::new(&mut this.inner).poll_read(cx, &mut read) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(())) => {}
            }
            let got = read.filled();
            if got.is_empty() {
                // End of stream: deliver whatever was seen, then EOF.
                this.detecting = false;
                this.head = std::mem::take(&mut this.seen);
                this.head_pos = 0;
                if this.head.is_empty() {
                    return Poll::Ready(Ok(()));
                }
                continue;
            }
            this.seen.extend_from_slice(got);
            if this.seen.len() < 4 && b"ICY ".starts_with(&this.seen) {
                continue; // could still become "ICY "; wait for more bytes
            }
            this.detecting = false;
            let seen = std::mem::take(&mut this.seen);
            this.head = if seen.starts_with(b"ICY ") {
                let mut rewritten = b"HTTP/1.0 ".to_vec();
                rewritten.extend_from_slice(&seen[4..]);
                rewritten
            } else {
                seen
            };
            this.head_pos = 0;
        }
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for IcyStatus<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Scheme plus authority identifies an origin for credential forwarding: a
/// redirect keeps authorization only while both are unchanged.
pub(crate) fn origin(endpoint: &Endpoint) -> (Option<&str>, Option<&str>) {
    (
        endpoint.uri.scheme_str(),
        endpoint.uri.authority().map(|a| a.as_str()),
    )
}
/// Resolve a redirect `Location` against the requesting endpoint. Absolute
/// HTTP/HTTPS targets reuse configured-URL validation; absolute-path and
/// scheme-relative targets resolve against the current origin. Anything else
/// (relative paths, other schemes, embedded credentials) fails the attempt
/// rather than guessing a destination. Fragments are stripped, never sent.
fn resolve_redirect(base: &Endpoint, headers: &http::HeaderMap) -> Result<Endpoint, Failure> {
    let location = headers
        .get(http::header::LOCATION)
        .ok_or(Failure::Redirect)?
        .to_str()
        .map_err(|_| Failure::Redirect)?;
    let location = location.trim_matches([' ', '\t']);
    if location.is_empty() || location.len() > 2048 {
        return Err(Failure::Redirect);
    }
    let location = location.split('#').next().unwrap_or("");
    if location.is_empty() {
        return Err(Failure::Redirect);
    }
    let url = if location.starts_with("http://") || location.starts_with("https://") {
        location.to_owned()
    } else if location.starts_with("//") {
        format!(
            "{}:{location}",
            base.uri.scheme_str().ok_or(Failure::Redirect)?
        )
    } else if location.starts_with('/') {
        format!(
            "{}://{}{location}",
            base.uri.scheme_str().ok_or(Failure::Redirect)?,
            base.uri.authority().ok_or(Failure::Redirect)?.as_str()
        )
    } else {
        return Err(Failure::Redirect);
    };
    Endpoint::parse(&url).map_err(|_| Failure::Redirect)
}

pub(crate) struct Transport {
    dns: ResolverConfig,
    options: ResolverOpts,
    tls: Arc<ClientConfig>,
    hosts: Arc<Hosts>,
    /// Decides what counts as a public destination; replaced in tests.
    public: fn(SocketAddr) -> bool,
}
impl Transport {
    pub(crate) fn new() -> Result<Self, Error> {
        let (config, mut options) = hickory_resolver::system_conf::read_system_conf()
            .map_err(|e| Error::caused("relays: cannot load system DNS configuration", e))?;
        // Bound system nameserver fanout and remove search expansion. URLs use
        // explicit DNS names; /etc/hosts remains available through the resolver.
        let servers: Vec<_> = config.name_servers().iter().take(4).cloned().collect();
        let dns = ResolverConfig::from_parts(None, vec![], servers);
        let mut hosts = Hosts::default();
        match std::fs::File::open("/etc/hosts") {
            Ok(file) => {
                use std::io::Read;
                let mut bytes = Vec::new();
                file.take(128 * 1024 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| Error::caused("relays: cannot read /etc/hosts", e))?;
                if bytes.len() > 128 * 1024 {
                    return Err(Error::Configuration(
                        "relay hosts configuration exceeds limit",
                    ));
                }
                hosts
                    .read_hosts_conf(bytes.as_slice())
                    .map_err(|e| Error::caused("relays: invalid /etc/hosts", e))?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(Error::caused("relays: cannot read /etc/hosts", error));
            }
        }
        options.use_hosts_file = ResolveHosts::Never;
        options.attempts = 1;
        options.num_concurrent_reqs = 1;
        options.cache_size = 0;
        options.preserve_intermediates = false;
        options.timeout = Duration::from_secs(2);
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut tls = ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::caused("relays: TLS configuration failed", e))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self {
            dns,
            options,
            tls: Arc::new(tls),
            hosts: Arc::new(hosts),
            public: is_public_address,
        })
    }
    async fn connect(
        &self,
        endpoint: &Endpoint,
        tasks: &TaskScope,
        own: [SocketAddr; 2],
        reach: Reach,
    ) -> Result<TcpStream, Failure> {
        let addresses: Vec<IpAddr> = match endpoint.host.parse() {
            Ok(ip) => vec![ip],
            Err(_) => {
                let provider = DnsRuntime {
                    tasks: tasks.clone(),
                    io: TokioRuntimeProvider::default(),
                };
                let mut resolver = Resolver::builder_with_config(self.dns.clone(), provider)
                    .with_options(self.options.clone())
                    .build()
                    .map_err(|_| Failure::Dns)?;
                resolver.set_hosts(self.hosts.clone());
                let lookup = resolver
                    .lookup_ip(endpoint.host.as_str())
                    .await
                    .map_err(|_| Failure::Dns)?;
                lookup.iter().take(16).collect()
            }
        };
        for ip in addresses {
            let address = SocketAddr::new(ip, endpoint.port);
            // 0.0.0.0 and :: reach this machine on most systems, whatever its
            // bind addresses are, so they are never a valid upstream.
            if ip.to_canonical().is_unspecified() {
                return Err(Failure::SelfTarget);
            }
            if own.iter().any(|bind| {
                bind.port() == address.port()
                    && (bind.ip().to_canonical() == ip.to_canonical()
                        || (bind.ip().is_unspecified() && ip.to_canonical().is_loopback()))
            }) {
                return Err(Failure::SelfTarget);
            }
            // Checked on the very address we connect to, so a hostname that
            // resolves differently on a second lookup cannot slip past.
            if reach == Reach::PublicOnly && !(self.public)(address) {
                return Err(Failure::Blocked);
            }
            if let Ok(stream) = TcpStream::connect(address).await {
                if own
                    .iter()
                    .any(|bind| bind.port() == address.port() && bind.ip().is_unspecified())
                    && stream
                        .local_addr()
                        .is_ok_and(|local| local.ip().to_canonical() == ip.to_canonical())
                {
                    return Err(Failure::SelfTarget);
                }
                return Ok(stream);
            }
        }
        Err(Failure::Connect)
    }
    pub(crate) async fn open(
        &self,
        endpoint: &Endpoint,
        config: &RelayConfig,
        auth: Option<&HeaderValue>,
        tasks: &TaskScope,
        own: [SocketAddr; 2],
    ) -> Result<hyper::Response<hyper::body::Incoming>, Failure> {
        self.open_with(endpoint, config, auth, tasks, own, Reach::Trusted)
            .await
    }
    pub(crate) async fn open_with(
        &self,
        endpoint: &Endpoint,
        config: &RelayConfig,
        auth: Option<&HeaderValue>,
        tasks: &TaskScope,
        own: [SocketAddr; 2],
        reach: Reach,
    ) -> Result<hyper::Response<hyper::body::Incoming>, Failure> {
        // Redirect chains are bounded by configuration and loop-checked; each
        // hop revalidates scheme/host/port and re-runs the self-target guard
        // in connect(). Credentials never cross origins: the first origin
        // change drops authorization for the rest of the chain.
        let initial = endpoint.clone();
        let mut endpoint = endpoint.clone();
        let mut auth = auth.cloned();
        let mut visited = Vec::new();
        let mut hops = 0u8;
        let mut initial_public = false;
        loop {
            // A redirect from a public server to another origin must stay public.
            let hop_reach = if reach == Reach::PublicOnly
                || (hops > 0 && initial_public && origin(&endpoint) != origin(&initial))
            {
                Reach::PublicOnly
            } else {
                Reach::Trusted
            };
            let (response, public) = self
                .get(&endpoint, config, auth.as_ref(), tasks, own, hop_reach)
                .await?;
            if hops == 0 {
                initial_public = public;
            }
            let redirect = matches!(
                response.status(),
                http::StatusCode::MOVED_PERMANENTLY
                    | http::StatusCode::FOUND
                    | http::StatusCode::SEE_OTHER
                    | http::StatusCode::TEMPORARY_REDIRECT
                    | http::StatusCode::PERMANENT_REDIRECT
            );
            if !redirect {
                if response.status() != http::StatusCode::OK {
                    return Err(Failure::Status(response.status().as_u16()));
                }
                let mut response = response;
                response.extensions_mut().insert(Resolved {
                    endpoint: endpoint.clone(),
                    authenticated: auth.is_some(),
                    public,
                });
                return Ok(response);
            }
            // Disabled preserves historical behavior: the 3xx itself fails
            // the attempt with its status visible.
            if config.max_redirects == 0 {
                return Err(Failure::Status(response.status().as_u16()));
            }
            if hops >= config.max_redirects {
                return Err(Failure::Redirect);
            }
            let next = resolve_redirect(&endpoint, response.headers())?;
            if visited.contains(&next.uri) {
                return Err(Failure::Redirect);
            }
            visited.push(endpoint.uri.clone());
            if origin(&next) != origin(&endpoint) {
                auth = None;
            }
            endpoint = next;
            hops = hops.saturating_add(1);
        }
    }
    /// GET a small object (playlist, segment) completely, bounded by `limit` bytes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn fetch(
        &self,
        endpoint: &Endpoint,
        config: &RelayConfig,
        auth: Option<&HeaderValue>,
        tasks: &TaskScope,
        own: [SocketAddr; 2],
        limit: usize,
        reach: Reach,
    ) -> Result<bytes::Bytes, Failure> {
        let response = self
            .open_with(endpoint, config, auth, tasks, own, reach)
            .await?;
        read_limited(
            response.into_body(),
            limit,
            Duration::from_millis(config.audio_timeout_ms),
        )
        .await
    }
    /// POST a small body and return the status and headers. The response body is
    /// never read. The destination is operator-configured, so private addresses
    /// are allowed; the caller bounds the whole call with a timeout.
    pub(crate) async fn post(
        &self,
        endpoint: &Endpoint,
        headers: http::HeaderMap,
        body: bytes::Bytes,
    ) -> Result<(http::StatusCode, http::HeaderMap), Failure> {
        let tasks = TaskScope::default();
        // Port 0 is never a listening port, so nothing is treated as this server.
        let own = [SocketAddr::from(([0, 0, 0, 0], 0)); 2];
        let socket = self.connect(endpoint, &tasks, own, Reach::Trusted).await?;
        let io: Box<dyn RelayIo + Send + Unpin> = if endpoint.tls {
            let name = ServerName::try_from(endpoint.host.clone()).map_err(|_| Failure::Tls)?;
            Box::new(
                TlsConnector::from(self.tls.clone())
                    .connect(name, socket)
                    .await
                    .map_err(|_| Failure::Tls)?,
            )
        } else {
            Box::new(socket)
        };
        let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
            .max_headers(MAX_HEADERS)
            .max_header_size(HEADER_BYTES)
            .handshake(TokioIo::new(io))
            .await
            .map_err(|_| Failure::Headers)?;
        tasks.spawn(async move {
            let _ = connection.await;
        })?;
        let path = endpoint.uri.path_and_query().map_or("/", |p| p.as_str());
        let mut request = Request::builder()
            .method("POST")
            .uri(path)
            .header(
                "host",
                endpoint.uri.authority().ok_or(Failure::Internal)?.as_str(),
            )
            .header("user-agent", "Quikcast")
            .header("connection", "close")
            .body(http_body_util::Full::new(body))
            .map_err(|_| Failure::Internal)?;
        request.headers_mut().extend(headers);
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| Failure::Headers)?;
        let answer = (response.status(), response.headers().clone());
        drop(response);
        tasks.close().await;
        Ok(answer)
    }
    async fn get(
        &self,
        endpoint: &Endpoint,
        config: &RelayConfig,
        auth: Option<&HeaderValue>,
        tasks: &TaskScope,
        own: [SocketAddr; 2],
        reach: Reach,
    ) -> Result<(hyper::Response<hyper::body::Incoming>, bool), Failure> {
        let connected = async {
            let socket = self.connect(endpoint, tasks, own, reach).await?;
            let public = socket.peer_addr().is_ok_and(|a| (self.public)(a));
            let io: Box<dyn RelayIo + Send + Unpin> = if endpoint.tls {
                let name = ServerName::try_from(endpoint.host.clone()).map_err(|_| Failure::Tls)?;
                Box::new(
                    TlsConnector::from(self.tls.clone())
                        .connect(name, socket)
                        .await
                        .map_err(|_| Failure::Tls)?,
                )
            } else {
                Box::new(socket)
            };
            Ok::<_, Failure>((
                Box::new(IcyStatus::new(io)) as Box<dyn RelayIo + Send + Unpin>,
                public,
            ))
        };
        let (io, public) = timeout(Duration::from_millis(config.connect_timeout_ms), connected)
            .await
            .map_err(|_| Failure::ConnectTimeout)??;
        let mut builder = hyper::client::conn::http1::Builder::new();
        builder
            .max_headers(MAX_HEADERS)
            .max_header_size(HEADER_BYTES)
            .read_buf_exact_size(Some(CHUNK_BYTES));
        let (mut sender, connection) = builder
            .handshake(TokioIo::new(io))
            .await
            .map_err(|_| Failure::Headers)?;
        tasks.spawn(async move {
            let _ = connection.await;
        })?;
        let path = endpoint.uri.path_and_query().map_or("/", |p| p.as_str());
        let mut request = Request::builder()
            .method("GET")
            .uri(path)
            .header(
                "host",
                endpoint.uri.authority().ok_or(Failure::Internal)?.as_str(),
            )
            .header("user-agent", "Quikcast")
            .header("accept-encoding", "identity")
            .header("icy-metadata", "1")
            .header("connection", "close")
            .body(Empty::<bytes::Bytes>::new())
            .map_err(|_| Failure::Internal)?;
        if let Some(auth) = auth {
            request.headers_mut().insert("authorization", auth.clone());
        }
        for (name, value) in &config.extra_headers {
            if let (Ok(name), Ok(value)) = (
                http::HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                request.headers_mut().insert(name, value);
            }
        }
        let response = timeout(
            Duration::from_millis(config.header_timeout_ms),
            sender.send_request(request),
        )
        .await
        .map_err(|_| Failure::HeaderTimeout)?
        .map_err(|_| Failure::Headers)?;
        Ok((response, public))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_rustls::{
        TlsAcceptor,
        rustls::{
            ServerConfig,
            pki_types::{CertificateDer, PrivatePkcs8KeyDer},
        },
    };
    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
    /// Hand-rolled origin: reads one request head, checks it, writes a canned
    /// response. Loops for `connections` requests.
    async fn serve(
        listener: tokio::net::TcpListener,
        connections: usize,
        check: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
        respond: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static,
    ) -> TestResult {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for _ in 0..connections {
            let (mut socket, _) = listener.accept().await?;
            let mut request = vec![];
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await?);
                if request.len() > 8192 {
                    return Err("large test request".into());
                }
            }
            let head = String::from_utf8_lossy(&request).into_owned();
            check(&head).map_err(io::Error::other)?;
            socket.write_all(&respond(&head)).await?;
        }
        Ok(())
    }
    fn own() -> [SocketAddr; 2] {
        [SocketAddr::from(([127, 0, 0, 1], 1)); 2]
    }
    async fn open_url(
        transport: &Transport,
        config: &RelayConfig,
        url: &str,
        auth: Option<&HeaderValue>,
    ) -> Result<hyper::Response<hyper::body::Incoming>, Failure> {
        let endpoint = Endpoint::parse(url).map_err(|_| Failure::Internal)?;
        let scope = TaskScope::default();
        let result = transport.open(&endpoint, config, auth, &scope, own()).await;
        scope.close().await;
        result
    }
    #[tokio::test]
    async fn shoutcast_icy_status_line_is_accepted() -> TestResult {
        use http_body_util::BodyExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let origin = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = origin.local_addr()?.port();
        // SHOUTcast v1 style: no content length, body delimited by closing the connection.
        let task = tokio::spawn(async move {
            let (mut socket, _) = origin.accept().await?;
            let mut request = vec![];
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await?);
            }
            socket
                .write_all(b"ICY 200 OK\r\nicy-name:Old Radio\r\nicy-metaint:8192\r\ncontent-type:audio/mpeg\r\n\r\nabc")
                .await?;
            socket.shutdown().await?;
            let mut rest = vec![];
            let _ = socket.read_to_end(&mut rest).await;
            Ok::<_, io::Error>(())
        });
        let transport = Transport::new()?;
        let config = RelayConfig {
            connect_timeout_ms: 2000,
            ..Default::default()
        };
        // The scope owns the connection driver, so it must outlive the body read.
        let scope = TaskScope::default();
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{port}/stream"))
            .map_err(|_| io::Error::other("endpoint"))?;
        let response = transport
            .open(&endpoint, &config, None, &scope, own())
            .await
            .map_err(|f| io::Error::other(f.label()))?;
        assert_eq!(response.status(), http::StatusCode::OK);
        assert_eq!(response.headers()["icy-name"], "Old Radio");
        assert_eq!(response.headers()["icy-metaint"], "8192");
        assert_eq!(
            response.into_body().collect().await?.to_bytes(),
            b"abc".as_slice()
        );
        scope.close().await;
        timeout(Duration::from_secs(5), task).await???;
        Ok(())
    }
    #[tokio::test]
    async fn icy_prefix_detection_handles_split_reads_and_other_responses() -> TestResult {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Delivered one byte at a time: still rewritten.
        let (mut writer, reader) = tokio::io::duplex(64);
        let mut shim = IcyStatus::new(reader);
        tokio::spawn(async move {
            for byte in b"ICY 200 OK\r\n" {
                let _ = writer.write_all(&[*byte]).await;
                tokio::task::yield_now().await;
            }
        });
        let mut out = String::new();
        shim.read_to_string(&mut out).await?;
        assert_eq!(out, "HTTP/1.0 200 OK\r\n");
        // HTTP responses, near misses and tiny streams pass through unchanged.
        for input in [
            "HTTP/1.1 200 OK\r\n\r\n",
            "ICX 200 OK\r\n",
            "ICY",
            "IC",
            "",
            "icy 200",
        ] {
            let mut shim = IcyStatus::new(input.as_bytes());
            let mut out = String::new();
            shim.read_to_string(&mut out).await?;
            assert_eq!(out, input);
        }
        Ok(())
    }
    // ---- destination policy ----
    static PUBLIC_PORTS: Mutex<Vec<u16>> = Mutex::new(Vec::new());
    /// Test classifier: an address is "public" when its port was registered.
    fn public_by_port(address: SocketAddr) -> bool {
        PUBLIC_PORTS
            .lock()
            .is_ok_and(|ports| ports.contains(&address.port()))
    }
    fn mark_public(port: u16) {
        if let Ok(mut ports) = PUBLIC_PORTS.lock() {
            ports.push(port);
        }
    }
    async fn bind() -> Result<(tokio::net::TcpListener, u16), io::Error> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        Ok((listener, port))
    }
    fn redirecting(port: u16) -> impl Fn(&str) -> Vec<u8> + Send + Sync + 'static {
        move |_| {
            format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/stream\r\nContent-Length: 0\r\n\r\n")
                .into_bytes()
        }
    }
    fn audio(_: &str) -> Vec<u8> {
        b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 3\r\n\r\nabc".to_vec()
    }
    fn follow() -> RelayConfig {
        RelayConfig {
            max_redirects: 3,
            connect_timeout_ms: 2000,
            ..Default::default()
        }
    }
    #[test]
    fn address_classification_covers_private_and_reserved_ranges() -> TestResult {
        let public = |text: &str| -> Result<bool, std::net::AddrParseError> {
            Ok(is_public_address(SocketAddr::new(text.parse()?, 80)))
        };
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "192.0.0.1",
            "198.18.0.1",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "fec0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
        ] {
            assert!(!public(private)?, "{private} must not be public");
        }
        for global in [
            "8.8.8.8",
            "1.1.1.1",
            "93.184.216.34",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "198.20.0.1",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            assert!(public(global)?, "{global} must be public");
        }
        Ok(())
    }
    #[tokio::test]
    async fn unspecified_destinations_are_always_self_targets() -> TestResult {
        let transport = Transport::new()?;
        for url in [
            "http://0.0.0.0:9/x",
            "http://[::]:9/x",
            "http://[::ffff:0.0.0.0]:9/x",
        ] {
            let scope = TaskScope::default();
            let endpoint = Endpoint::parse(url).map_err(|_| io::Error::other("endpoint"))?;
            let result = transport
                .open(&endpoint, &follow(), None, &scope, own())
                .await;
            assert!(matches!(result, Err(Failure::SelfTarget)), "{url}");
            scope.close().await;
        }
        Ok(())
    }
    #[tokio::test]
    async fn a_public_upstream_cannot_redirect_into_a_private_network() -> TestResult {
        let (public, public_port) = bind().await?;
        let (private, private_port) = bind().await?;
        mark_public(public_port);
        let first = tokio::spawn(serve(public, 1, |_| Ok(()), redirecting(private_port)));
        let mut transport = Transport::new()?;
        transport.public = public_by_port;
        let scope = TaskScope::default();
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{public_port}/start"))
            .map_err(|_| io::Error::other("endpoint"))?;
        let result = transport
            .open(&endpoint, &follow(), None, &scope, own())
            .await;
        assert!(
            matches!(result, Err(Failure::Blocked)),
            "{:?}",
            result.err()
        );
        // Nothing was ever sent to the private target.
        let contacted = timeout(Duration::from_millis(300), private.accept()).await;
        assert!(contacted.is_err(), "private target must not be contacted");
        scope.close().await;
        timeout(Duration::from_secs(5), first).await???;
        Ok(())
    }
    #[tokio::test]
    async fn public_to_public_and_private_to_private_redirects_still_work() -> TestResult {
        use http_body_util::BodyExt;
        // Public -> public: allowed.
        let (a, a_port) = bind().await?;
        let (b, b_port) = bind().await?;
        mark_public(a_port);
        mark_public(b_port);
        let ta = tokio::spawn(serve(a, 1, |_| Ok(()), redirecting(b_port)));
        let tb = tokio::spawn(serve(b, 1, |_| Ok(()), audio));
        let mut transport = Transport::new()?;
        transport.public = public_by_port;
        let scope = TaskScope::default();
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{a_port}/start"))
            .map_err(|_| io::Error::other("endpoint"))?;
        let response = transport
            .open(&endpoint, &follow(), None, &scope, own())
            .await
            .map_err(|f| io::Error::other(f.label()))?;
        assert_eq!(
            response.into_body().collect().await?.to_bytes(),
            b"abc".as_slice()
        );
        scope.close().await;
        timeout(Duration::from_secs(5), ta).await???;
        timeout(Duration::from_secs(5), tb).await???;
        // Private -> private (an operator-configured private upstream): trusted.
        let (c, c_port) = bind().await?;
        let (d, d_port) = bind().await?;
        let tc = tokio::spawn(serve(c, 1, |_| Ok(()), redirecting(d_port)));
        let td = tokio::spawn(serve(d, 1, |_| Ok(()), audio));
        let scope = TaskScope::default();
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{c_port}/start"))
            .map_err(|_| io::Error::other("endpoint"))?;
        let response = transport
            .open(&endpoint, &follow(), None, &scope, own())
            .await
            .map_err(|f| io::Error::other(f.label()))?;
        assert_eq!(
            response.into_body().collect().await?.to_bytes(),
            b"abc".as_slice()
        );
        scope.close().await;
        timeout(Duration::from_secs(5), tc).await???;
        timeout(Duration::from_secs(5), td).await???;
        Ok(())
    }
    #[tokio::test]
    async fn fetch_honours_the_requested_reach_for_referenced_urls() -> TestResult {
        let (origin_a, port) = bind().await?;
        let task = tokio::spawn(serve(origin_a, 1, |_| Ok(()), audio));
        let transport = {
            let mut t = Transport::new()?;
            t.public = public_by_port; // port is not registered: this is "private"
            t
        };
        let scope = TaskScope::default();
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{port}/seg"))
            .map_err(|_| io::Error::other("endpoint"))?;
        let blocked = transport
            .fetch(
                &endpoint,
                &follow(),
                None,
                &scope,
                own(),
                1024,
                Reach::PublicOnly,
            )
            .await;
        assert!(matches!(blocked, Err(Failure::Blocked)));
        // The same address is fine when the reference came from a trusted origin.
        let body = transport
            .fetch(
                &endpoint,
                &follow(),
                None,
                &scope,
                own(),
                1024,
                Reach::Trusted,
            )
            .await
            .map_err(|f| io::Error::other(f.label()))?;
        assert_eq!(body.as_ref(), b"abc");
        scope.close().await;
        timeout(Duration::from_secs(5), task).await???;
        Ok(())
    }
    #[tokio::test]
    async fn tls_checks_certificates_and_supports_authenticated_https() -> TestResult {
        let cert = CertificateDer::from(
            include_bytes!("../../fixtures/relay/localhost-cert.der").to_vec(),
        );
        let key = PrivatePkcs8KeyDer::from(
            include_bytes!("../../fixtures/relay/localhost-key.der").to_vec(),
        );
        let server = ServerConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key.into())?;
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let server_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            // First client must reject our untrusted fixture. Second uses a test-only root.
            for index in 0..2 {
                let (socket, _) = listener.accept().await?;
                match acceptor.accept(socket).await {
                    Err(_) if index == 0 => continue,
                    Err(error) => return Err(error),
                    Ok(mut socket) => {
                        let mut request = vec![];
                        while !request.ends_with(b"\r\n\r\n") {
                            request.push(socket.read_u8().await?);
                            if request.len() > 4096 {
                                return Err(io::Error::other("large test request"));
                            }
                        }
                        assert!(
                            String::from_utf8_lossy(&request).contains("authorization: Basic dTpw")
                        );
                        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 3\r\n\r\nabc").await?;
                    }
                }
            }
            Ok::<_, io::Error>(())
        });
        let config = RelayConfig {
            url: Some(format!("https://localhost:{}/stream", address.port())),
            connect_timeout_ms: 1000,
            ..Default::default()
        };
        let endpoint = config.endpoint()?;
        let mut transport = Transport::new()?;
        let scope = TaskScope::default();
        let result = transport
            .open(
                &endpoint,
                &config,
                None,
                &scope,
                [SocketAddr::from(([127, 0, 0, 1], 1)); 2],
            )
            .await;
        assert!(matches!(result, Err(Failure::Tls)));
        scope.close().await;
        let mut roots = RootCertStore::empty();
        roots.add(cert)?;
        transport.tls = Arc::new(
            ClientConfig::builder_with_provider(Arc::new(
                tokio_rustls::rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth(),
        );
        let scope = TaskScope::default();
        let mut auth = HeaderValue::from_static("Basic dTpw");
        auth.set_sensitive(true);
        let response = transport
            .open(
                &endpoint,
                &config,
                Some(&auth),
                &scope,
                [SocketAddr::from(([127, 0, 0, 1], 1)); 2],
            )
            .await
            .map_err(|f| io::Error::other(f.label()))?;
        use http_body_util::BodyExt;
        let bytes = response.into_body().collect().await?.to_bytes();
        assert_eq!(bytes, b"abc".as_slice());
        scope.close().await;
        timeout(Duration::from_secs(2), server_task).await???;
        Ok(())
    }
    #[test]
    fn redirect_targets_resolve_conservatively() -> TestResult {
        let base = Endpoint::parse("http://origin.example/live").map_err(io::Error::other)?;
        let resolve = |location: Option<&str>| {
            let mut headers = http::HeaderMap::new();
            if let Some(value) = location {
                headers.insert(
                    http::header::LOCATION,
                    value.parse().map_err(|e| format!("bad test header: {e}"))?,
                );
            }
            resolve_redirect(&base, &headers)
                .map(|e| e.uri.to_string())
                .map_err(|f| f.label().to_owned())
        };
        assert_eq!(
            resolve(Some("http://cdn.example/live"))?,
            "http://cdn.example/live"
        );
        assert_eq!(
            resolve(Some("https://cdn.example:8443/live"))?,
            "https://cdn.example:8443/live"
        );
        assert_eq!(
            resolve(Some("//cdn.example/live"))?,
            "http://cdn.example/live"
        );
        assert_eq!(
            resolve(Some("/live?q=1"))?,
            "http://origin.example/live?q=1"
        );
        // Fragments are stripped, never sent.
        assert_eq!(
            resolve(Some("http://cdn.example/live#frag"))?,
            "http://cdn.example/live"
        );
        for bad in [
            None,
            Some(""),
            Some("   "),
            Some("relative/path"),
            Some("ftp://cdn.example/live"),
            Some("http://user:pass@cdn.example/live"),
            Some("http://cdn.example:0/live"),
            Some("//user@cdn.example/live"),
            Some("http://"),
        ] {
            assert!(resolve(bad).is_err(), "accepted {bad:?}");
        }
        Ok(())
    }
    #[tokio::test]
    async fn redirects_follow_same_origin_with_credentials() -> TestResult {
        use http_body_util::BodyExt;
        // One origin (single port): /start redirects to /stream, which keeps
        // serving only when authorization survives the hop.
        let server = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = server.local_addr()?.port();
        let task = tokio::spawn(serve(
            server,
            2,
            |head| {
                if head.contains("authorization: Basic dTpw") {
                    Ok(())
                } else {
                    Err("origin missed credentials".into())
                }
            },
            |head| {
                if head.contains("GET /start ") {
                    b"HTTP/1.1 301 Moved Permanently\r\nLocation: /stream\r\nContent-Length: 0\r\n\r\n"
                    .to_vec()
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 3\r\n\r\nabc"
                        .to_vec()
                }
            },
        ));
        let transport = Transport::new()?;
        let config = RelayConfig {
            max_redirects: 3,
            connect_timeout_ms: 2000,
            header_timeout_ms: 2000,
            ..Default::default()
        };
        let mut auth = HeaderValue::from_static("Basic dTpw");
        auth.set_sensitive(true);
        let response = open_url(
            &transport,
            &config,
            &format!("http://127.0.0.1:{port}/start"),
            Some(&auth),
        )
        .await
        .map_err(|f| io::Error::other(f.label()))?;
        assert_eq!(response.status(), http::StatusCode::OK);
        assert_eq!(
            response.into_body().collect().await?.to_bytes(),
            b"abc".as_slice()
        );
        timeout(Duration::from_secs(5), task).await???;
        Ok(())
    }
    #[tokio::test]
    async fn redirects_drop_credentials_across_origins() -> TestResult {
        use http_body_util::BodyExt;
        let target = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let target_port = target.local_addr()?.port();
        let target_task = tokio::spawn(serve(
            target,
            1,
            |head| {
                if head.contains("authorization:") {
                    Err("credentials crossed origins".into())
                } else {
                    Ok(())
                }
            },
            |_| {
                b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 3\r\n\r\nabc"
                    .to_vec()
            },
        ));
        let redirect = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let redirect_port = redirect.local_addr()?.port();
        let redirect_task = tokio::spawn(serve(
            redirect,
            1,
            |head| {
                if head.contains("authorization: Basic dTpw") {
                    Ok(())
                } else {
                    Err("redirect missed credentials".into())
                }
            },
            move |_| {
                format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/stream\r\nContent-Length: 0\r\n\r\n"
            )
            .into_bytes()
            },
        ));
        let transport = Transport::new()?;
        let config = RelayConfig {
            max_redirects: 3,
            connect_timeout_ms: 2000,
            header_timeout_ms: 2000,
            ..Default::default()
        };
        let mut auth = HeaderValue::from_static("Basic dTpw");
        auth.set_sensitive(true);
        let response = open_url(
            &transport,
            &config,
            &format!("http://127.0.0.1:{redirect_port}/start"),
            Some(&auth),
        )
        .await
        .map_err(|f| io::Error::other(f.label()))?;
        assert_eq!(response.status(), http::StatusCode::OK);
        assert_eq!(
            response.into_body().collect().await?.to_bytes(),
            b"abc".as_slice()
        );
        timeout(Duration::from_secs(5), redirect_task).await???;
        timeout(Duration::from_secs(5), target_task).await???;
        Ok(())
    }
    #[tokio::test]
    async fn redirects_reject_loops_exhaustion_and_opt_out() -> TestResult {
        // Looping pair: A -> B -> A. Serves enough connections for detection.
        let listener_a = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port_a = listener_a.local_addr()?.port();
        let listener_b = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port_b = listener_b.local_addr()?.port();
        let task_a = tokio::spawn(serve(
            listener_a,
            1,
            |_| Ok(()),
            move |_| {
                format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port_b}/b\r\nContent-Length: 0\r\n\r\n"
            )
            .into_bytes()
            },
        ));
        let task_b = tokio::spawn(serve(
            listener_b,
            1,
            |_| Ok(()),
            move |_| {
                format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port_a}/a\r\nContent-Length: 0\r\n\r\n"
            )
            .into_bytes()
            },
        ));
        let transport = Transport::new()?;
        let looping = RelayConfig {
            max_redirects: 8,
            connect_timeout_ms: 2000,
            header_timeout_ms: 2000,
            ..Default::default()
        };
        assert!(matches!(
            open_url(
                &transport,
                &looping,
                &format!("http://127.0.0.1:{port_a}/a"),
                None
            )
            .await,
            Err(Failure::Redirect)
        ));
        timeout(Duration::from_secs(5), task_a).await???;
        timeout(Duration::from_secs(5), task_b).await???;
        // Endless same-server chain exhausts the hop budget.
        let endless = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let endless_port = endless.local_addr()?.port();
        let endless_task = tokio::spawn(serve(
            endless,
            2,
            |_| Ok(()),
            move |head| {
                let path = if head.contains("GET /one ") {
                    "/two"
                } else {
                    "/three"
                };
                format!(
                "HTTP/1.1 301 Moved Permanently\r\nLocation: http://127.0.0.1:{endless_port}{path}\r\nContent-Length: 0\r\n\r\n"
            )
            .into_bytes()
            },
        ));
        let budgeted = RelayConfig {
            max_redirects: 1,
            connect_timeout_ms: 2000,
            header_timeout_ms: 2000,
            ..Default::default()
        };
        assert!(matches!(
            open_url(
                &transport,
                &budgeted,
                &format!("http://127.0.0.1:{endless_port}/one"),
                None
            )
            .await,
            Err(Failure::Redirect)
        ));
        timeout(Duration::from_secs(5), endless_task).await???;
        // Default opt-out preserves historical behavior: 3xx fails the attempt.
        let single = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let single_port = single.local_addr()?.port();
        let single_task = tokio::spawn(serve(
            single,
            1,
            |_| Ok(()),
            |_| {
                b"HTTP/1.1 301 Moved Permanently\r\nLocation: /elsewhere\r\nContent-Length: 0\r\n\r\n".to_vec()
            },
        ));
        assert!(matches!(
            open_url(
                &transport,
                &RelayConfig {
                    connect_timeout_ms: 2000,
                    header_timeout_ms: 2000,
                    ..Default::default()
                },
                &format!("http://127.0.0.1:{single_port}/start"),
                None
            )
            .await,
            Err(Failure::Status(301))
        ));
        timeout(Duration::from_secs(5), single_task).await???;
        // Absolute-path locations resolve against the requesting origin.
        let relative = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let relative_port = relative.local_addr()?.port();
        let relative_task = tokio::spawn(serve(
            relative,
            2,
            |_| Ok(()),
            move |head| {
                if head.contains("GET /start ") {
                    b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /stream\r\nContent-Length: 0\r\n\r\n".to_vec()
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 3\r\n\r\nabc"
                        .to_vec()
                }
            },
        ));
        let response = open_url(
            &transport,
            &budgeted,
            &format!("http://127.0.0.1:{relative_port}/start"),
            None,
        )
        .await
        .map_err(|f| io::Error::other(f.label()))?;
        assert_eq!(response.status(), http::StatusCode::OK);
        timeout(Duration::from_secs(5), relative_task).await???;
        Ok(())
    }
    #[tokio::test]
    async fn dns_timeout_drivers_are_bounded_and_joined() -> TestResult {
        let socket = tokio::net::UdpSocket::bind(("127.0.0.1", 0)).await?;
        let mut transport = Transport::new()?;
        use hickory_resolver::config::{ConnectionConfig, NameServerConfig};
        let mut connection = ConnectionConfig::udp();
        connection.port = socket.local_addr()?.port();
        transport.dns = ResolverConfig::from_parts(
            None,
            vec![],
            vec![NameServerConfig::new(
                socket.local_addr()?.ip(),
                true,
                vec![connection],
            )],
        );
        let config = RelayConfig {
            url: Some("http://unanswered.test/stream".into()),
            connect_timeout_ms: 40,
            ..Default::default()
        };
        let endpoint = config.endpoint()?;
        for _ in 0..4 {
            let scope = TaskScope::default();
            let result = transport
                .open(
                    &endpoint,
                    &config,
                    None,
                    &scope,
                    [SocketAddr::from(([127, 0, 0, 1], 1)); 2],
                )
                .await;
            assert!(matches!(result, Err(Failure::ConnectTimeout)));
            scope.close().await;
            assert_eq!(
                scope
                    .tasks
                    .lock()
                    .map_err(|_| io::Error::other("lock"))?
                    .len(),
                0
            );
        }
        Ok(())
    }
}
