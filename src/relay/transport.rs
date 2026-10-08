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
    name_server::GenericConnector,
    proto::{
        ProtoError,
        runtime::{RuntimeProvider, Spawn, TokioRuntimeProvider},
    },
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
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};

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
    fn spawn_bg<F>(&mut self, future: F)
    where
        F: Future<Output = Result<(), ProtoError>> + Send + 'static,
    {
        let _ = self.spawn(async move {
            let _ = future.await;
        });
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

pub(crate) struct Transport {
    dns: ResolverConfig,
    options: ResolverOpts,
    tls: Arc<ClientConfig>,
    hosts: Arc<Hosts>,
}
impl Transport {
    pub(crate) fn new() -> Result<Self, Error> {
        let (config, mut options) = hickory_resolver::system_conf::read_system_conf()
            .map_err(|_| Error::Configuration("cannot load relay DNS configuration"))?;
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
                    .map_err(|_| Error::Configuration("cannot read relay hosts configuration"))?;
                if bytes.len() > 128 * 1024 {
                    return Err(Error::Configuration(
                        "relay hosts configuration exceeds limit",
                    ));
                }
                hosts
                    .read_hosts_conf(bytes.as_slice())
                    .map_err(|_| Error::Configuration("invalid relay hosts configuration"))?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(Error::Configuration(
                    "cannot read relay hosts configuration",
                ));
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
        .map_err(|_| Error::Configuration("relay TLS configuration failed"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self {
            dns,
            options,
            tls: Arc::new(tls),
            hosts: Arc::new(hosts),
        })
    }
    async fn connect(
        &self,
        endpoint: &Endpoint,
        tasks: &TaskScope,
        own: [SocketAddr; 2],
    ) -> Result<TcpStream, Failure> {
        let addresses: Vec<IpAddr> = match endpoint.host.parse() {
            Ok(ip) => vec![ip],
            Err(_) => {
                let provider = GenericConnector::new(DnsRuntime {
                    tasks: tasks.clone(),
                    io: TokioRuntimeProvider::new(),
                });
                let mut resolver = Resolver::builder_with_config(self.dns.clone(), provider)
                    .with_options(self.options.clone())
                    .build();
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
            if own.iter().any(|bind| {
                bind.port() == address.port()
                    && (bind.ip().to_canonical() == ip.to_canonical()
                        || (bind.ip().is_unspecified() && ip.to_canonical().is_loopback()))
            }) {
                return Err(Failure::SelfTarget);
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
        let connected = async {
            let socket = self.connect(endpoint, tasks, own).await?;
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
            Ok::<_, Failure>(io)
        };
        let io = timeout(Duration::from_millis(config.connect_timeout_ms), connected)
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
            .header("user-agent", "Quikcast relay")
            .header("accept-encoding", "identity")
            .header("icy-metadata", "1")
            .header("connection", "close")
            .body(Empty::<bytes::Bytes>::new())
            .map_err(|_| Failure::Internal)?;
        if let Some(auth) = auth {
            request.headers_mut().insert("authorization", auth.clone());
        }
        let response = timeout(
            Duration::from_millis(config.header_timeout_ms),
            sender.send_request(request),
        )
        .await
        .map_err(|_| Failure::HeaderTimeout)?
        .map_err(|_| Failure::Headers)?;
        if response.status() != http::StatusCode::OK {
            return Err(Failure::Status(response.status().as_u16()));
        }
        Ok(response)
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
            url: Some(format!("https://{address}/stream")),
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
    #[tokio::test]
    async fn dns_timeout_drivers_are_bounded_and_joined() -> TestResult {
        let socket = tokio::net::UdpSocket::bind(("127.0.0.1", 0)).await?;
        let mut transport = Transport::new()?;
        use hickory_resolver::{config::NameServerConfig, proto::xfer::Protocol};
        transport.dns = ResolverConfig::from_parts(
            None,
            vec![],
            vec![NameServerConfig::new(socket.local_addr()?, Protocol::Udp)],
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
