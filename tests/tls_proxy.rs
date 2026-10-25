use base64::{Engine, engine::general_purpose::STANDARD};
use quikcast::{config::Config, server::Server};
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        ClientConfig, RootCertStore,
        pki_types::{CertificateDer, ServerName},
    },
};
use tokio_util::sync::CancellationToken;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const CERT: &[u8] = include_bytes!("../fixtures/relay/localhost-cert.der");
const KEY: &[u8] = include_bytes!("../fixtures/relay/localhost-key.der");
const BASE: &str = "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n[[mounts]]\npath='/radio.mp3'\nsecret='0123456789abcdef'\n";

struct Dir(PathBuf);
impl Dir {
    fn new() -> Result<Self> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir = std::env::temp_dir().join(format!("quikcast-tls-{}", u64::from_le_bytes(id)));
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
    fn pem(&self, name: &str, label: &str, der: &[u8]) -> Result<PathBuf> {
        let body = STANDARD.encode(der);
        let lines: Vec<_> = body
            .as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect();
        let path = self.0.join(name);
        std::fs::write(
            &path,
            format!(
                "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
                lines.join("\n")
            ),
        )?;
        Ok(path)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Running {
    public: SocketAddr,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<std::result::Result<(), quikcast::error::Error>>,
}
async fn start(text: &str) -> Result<Running> {
    let config: Config = toml::from_str(text)?;
    let server = Server::new(config)?.bind().await?;
    let public = server.address()?;
    let shutdown = server.shutdown_token();
    let task = tokio::spawn(server.run());
    Ok(Running {
        public,
        shutdown,
        task,
    })
}
impl Running {
    async fn stop(self) -> Result {
        self.shutdown.cancel();
        timeout(Duration::from_secs(5), self.task).await???;
        Ok(())
    }
}
async fn status<S: AsyncRead + AsyncWrite + Unpin>(socket: &mut S) -> Result<Option<String>> {
    socket
        .write_all(b"GET /radio.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let mut raw = Vec::new();
    match timeout(Duration::from_secs(3), socket.read_to_end(&mut raw)).await {
        Ok(Ok(_)) | Ok(Err(_)) => {}
        Err(_) => return Err("response timed out".into()),
    }
    Ok(String::from_utf8_lossy(&raw)
        .lines()
        .next()
        .filter(|l| l.starts_with("HTTP/"))
        .map(str::to_owned))
}
fn connector() -> Result<TlsConnector> {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(CERT.to_vec()))?;
    Ok(TlsConnector::from(Arc::new(
        ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    )))
}

#[tokio::test]
async fn public_listener_serves_https_and_rejects_plaintext() -> Result {
    let dir = Dir::new()?;
    let cert = dir.pem("cert.pem", "CERTIFICATE", CERT)?;
    let key = dir.pem("key.pem", "PRIVATE KEY", KEY)?;
    let server = start(&format!(
        "{BASE}[tls]\ncert_file='{}'\nkey_file='{}'\n",
        cert.display(),
        key.display()
    ))
    .await?;
    let tcp = TcpStream::connect(server.public).await?;
    let mut tls = connector()?
        .connect(ServerName::try_from("localhost")?, tcp)
        .await?;
    // No source is connected, so the mount answers 404 over TLS.
    assert_eq!(
        status(&mut tls).await?.as_deref(),
        Some("HTTP/1.1 404 Not Found")
    );
    // A plaintext request on the TLS port never reaches the HTTP layer.
    let mut plain = TcpStream::connect(server.public).await?;
    assert_eq!(status(&mut plain).await?, None);
    // An untrusted certificate is refused by clients using the default roots.
    let tcp = TcpStream::connect(server.public).await?;
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let strict = TlsConnector::from(Arc::new(
        ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    ));
    assert!(
        strict
            .connect(ServerName::try_from("localhost")?, tcp)
            .await
            .is_err()
    );
    server.stop().await
}

#[test]
fn tls_startup_fails_for_missing_or_mismatched_material() -> Result {
    let dir = Dir::new()?;
    let cert = dir.pem("cert.pem", "CERTIFICATE", CERT)?;
    let missing = format!(
        "{BASE}[tls]\ncert_file='{}'\nkey_file='{}'\n",
        cert.display(),
        dir.0.join("missing.pem").display()
    );
    assert!(Server::new(toml::from_str(&missing)?).is_err());
    let wrong_key = dir.pem("wrong.pem", "PRIVATE KEY", &KEY[..KEY.len() / 2])?;
    let mismatched = format!(
        "{BASE}[tls]\ncert_file='{}'\nkey_file='{}'\n",
        cert.display(),
        wrong_key.display()
    );
    assert!(Server::new(toml::from_str(&mismatched)?).is_err());
    Ok(())
}

#[tokio::test]
async fn proxy_protocol_supplies_the_client_address_for_access_rules() -> Result {
    let server = start(&format!(
        "{BASE}[trusted_proxies]\nips=['127.0.0.1']\nproxy_protocol=true\n[access]\nip_deny=['203.0.113.9']\n"
    ))
    .await?;
    for (header, expected) in [
        (
            b"PROXY TCP4 203.0.113.9 10.0.0.1 40000 8000\r\n".to_vec(),
            Some("HTTP/1.1 403 Forbidden"),
        ),
        (
            b"PROXY TCP4 203.0.113.10 10.0.0.1 40000 8000\r\n".to_vec(),
            Some("HTTP/1.1 404 Not Found"),
        ),
        // LOCAL/UNKNOWN keeps the transport peer (127.0.0.1, not denied).
        (
            b"PROXY UNKNOWN\r\n".to_vec(),
            Some("HTTP/1.1 404 Not Found"),
        ),
        // Plain HTTP without a PROXY header is not served on this listener.
        (Vec::new(), None),
        (b"PROXY garbage\r\n".to_vec(), None),
    ] {
        let mut socket = TcpStream::connect(server.public).await?;
        socket.write_all(&header).await?;
        assert_eq!(
            status(&mut socket).await?.as_deref(),
            expected,
            "{}",
            String::from_utf8_lossy(&header)
        );
    }
    server.stop().await
}

#[tokio::test]
async fn proxy_protocol_listener_ignores_untrusted_peers() -> Result {
    let server = start(&format!(
        "{BASE}[trusted_proxies]\nips=['10.0.0.0/8']\nproxy_protocol=true\n"
    ))
    .await?;
    let mut socket = TcpStream::connect(server.public).await?;
    socket
        .write_all(b"PROXY TCP4 203.0.113.10 10.0.0.1 40000 8000\r\n")
        .await?;
    assert_eq!(status(&mut socket).await?, None);
    server.stop().await
}
