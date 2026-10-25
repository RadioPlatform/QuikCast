//! Native HTTPS for the public listener. Certificates are PEM files read
//! synchronously during configuration preparation, so a bad or missing file
//! fails startup or a SIGHUP reload while the active certificate stays in use.
use crate::error::Error;
use serde::Deserialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

const MAX_CERT_BYTES: usize = 256 * 1024;
const MAX_KEY_BYTES: usize = 64 * 1024;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsConfig {
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
}

fn read(path: &Path, field: &str, max: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(max as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| Error::caused(format!("{field}: failed to read {}", path.display()), e))?;
    if bytes.len() > max {
        return Err(Error::validation(
            field,
            format!("{} exceeds {max} bytes", path.display()),
        ));
    }
    Ok(bytes)
}

impl TlsConfig {
    pub(crate) fn resolve(&mut self, parent: &Path) {
        self.cert_file = parent.join(&self.cert_file);
        self.key_file = parent.join(&self.key_file);
    }

    pub(crate) fn acceptor(&self) -> Result<TlsAcceptor, Error> {
        let certs = read(&self.cert_file, "tls.cert_file", MAX_CERT_BYTES)?;
        let certs = CertificateDer::pem_slice_iter(&certs)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| Error::caused("tls.cert_file: invalid PEM certificate chain", e))?;
        if certs.is_empty() || certs.len() > 8 {
            return Err(Error::validation(
                "tls.cert_file",
                "expected a PEM chain of one to eight certificates",
            ));
        }
        let key = read(&self.key_file, "tls.key_file", MAX_KEY_BYTES)?;
        let key = PrivateKeyDer::from_pem_slice(&key)
            .map_err(|e| Error::caused("tls.key_file: invalid PEM private key", e))?;
        let mut config = ServerConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::caused("tls: protocol configuration failed", e))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| Error::caused("tls: certificate and key do not match or are unusable", e))?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::Engine;

    pub(crate) fn pem(label: &str, der: &[u8]) -> String {
        let body = base64::engine::general_purpose::STANDARD.encode(der);
        let lines: Vec<_> = body
            .as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect();
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            lines.join("\n")
        )
    }
    pub(crate) fn fixture(dir: &Path) -> std::io::Result<TlsConfig> {
        let cert = pem(
            "CERTIFICATE",
            include_bytes!("../fixtures/relay/localhost-cert.der"),
        );
        let key = pem(
            "PRIVATE KEY",
            include_bytes!("../fixtures/relay/localhost-key.der"),
        );
        std::fs::write(dir.join("cert.pem"), cert)?;
        std::fs::write(dir.join("key.pem"), key)?;
        Ok(TlsConfig {
            cert_file: dir.join("cert.pem"),
            key_file: dir.join("key.pem"),
        })
    }
    fn temp_dir(tag: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir = std::env::temp_dir().join(format!("quikcast-{tag}-{}", u64::from_le_bytes(id)));
        std::fs::create_dir(&dir)?;
        Ok(dir)
    }

    #[test]
    fn loads_pem_chain_and_rejects_bad_material() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("tls-load")?;
        let config = fixture(&dir)?;
        config.acceptor()?;
        // Missing file names the field and path.
        let missing = TlsConfig {
            cert_file: dir.join("missing.pem"),
            key_file: config.key_file.clone(),
        };
        let error = missing.acceptor().err().ok_or("missing cert accepted")?;
        assert!(error.to_string().contains("tls.cert_file"), "{error}");
        // Garbage certificate and key.
        std::fs::write(dir.join("garbage.pem"), "not pem")?;
        let garbage = TlsConfig {
            cert_file: dir.join("garbage.pem"),
            key_file: config.key_file.clone(),
        };
        assert!(garbage.acceptor().is_err());
        let garbage_key = TlsConfig {
            cert_file: config.cert_file.clone(),
            key_file: dir.join("garbage.pem"),
        };
        assert!(garbage_key.acceptor().is_err());
        // Oversized input is bounded.
        std::fs::write(dir.join("big.pem"), vec![b'#'; MAX_CERT_BYTES + 1])?;
        let big = TlsConfig {
            cert_file: dir.join("big.pem"),
            key_file: config.key_file.clone(),
        };
        let error = big.acceptor().err().ok_or("oversized cert accepted")?;
        assert!(error.to_string().contains("exceeds"), "{error}");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn paths_resolve_beside_configuration() -> Result<(), Box<dyn std::error::Error>> {
        let mut config: TlsConfig =
            toml::from_str("cert_file='tls/cert.pem'\nkey_file='/abs/key.pem'")?;
        config.resolve(Path::new("/etc/quikcast"));
        assert_eq!(config.cert_file, Path::new("/etc/quikcast/tls/cert.pem"));
        assert_eq!(config.key_file, Path::new("/abs/key.pem"));
        assert!(toml::from_str::<TlsConfig>("cert_file='a'").is_err());
        assert!(toml::from_str::<TlsConfig>("cert_file='a'\nkey_file='b'\nextra=1").is_err());
        Ok(())
    }
}
