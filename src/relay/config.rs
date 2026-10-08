use crate::{config::Config, error::Error};
use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderValue, Uri};
use serde::Deserialize;
use std::{collections::HashSet, io::Read, path::PathBuf};

// Separate from retained encoded-media accounting; includes per-worker transport/DNS staging.
pub(crate) const WORKER_RESERVATION: usize = 2 * 1024 * 1024;
pub(crate) const MAX_RELAYS: usize = 16;

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayConfig {
    pub mount: String,
    pub url: String,
    pub username: Option<String>,
    pub secret_file: Option<PathBuf>,
    pub enabled: bool,
    pub connect_timeout_ms: u64,
    pub header_timeout_ms: u64,
    pub audio_timeout_ms: u64,
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub stable_connection_ms: u64,
    pub jitter_percent: u8,
}
impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            mount: String::new(),
            url: String::new(),
            username: None,
            secret_file: None,
            enabled: true,
            connect_timeout_ms: 10_000,
            header_timeout_ms: 5_000,
            audio_timeout_ms: 10_000,
            initial_backoff_ms: 1_000,
            max_backoff_ms: 60_000,
            stable_connection_ms: 30_000,
            jitter_percent: 20,
        }
    }
}

pub(crate) struct Endpoint {
    pub uri: Uri,
    pub host: String,
    pub port: u16,
    pub tls: bool,
}
impl RelayConfig {
    pub(crate) fn endpoint(&self) -> Result<Endpoint, Error> {
        let invalid = || Error::Configuration("invalid relay HTTP/HTTPS URL");
        if self.url.len() > 2048
            || self.url.contains('#')
            || self.url.bytes().any(|b| !b.is_ascii_graphic())
        {
            return Err(invalid());
        }
        let uri: Uri = self.url.parse().map_err(|_| invalid())?;
        let tls = match uri.scheme_str() {
            Some("http") => false,
            Some("https") => true,
            _ => return Err(invalid()),
        };
        let authority = uri.authority().ok_or_else(invalid)?;
        if authority.as_str().contains('@') {
            return Err(invalid());
        }
        let host = uri
            .host()
            .ok_or_else(invalid)?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        if host.is_empty()
            || host.len() > 253
            || tokio_rustls::rustls::pki_types::ServerName::try_from(host.clone()).is_err()
        {
            return Err(invalid());
        }
        let explicit_port = if authority.as_str().ends_with(']') {
            None
        } else {
            authority.as_str().rsplit_once(':').map(|(_, port)| port)
        };
        let port = match explicit_port {
            Some(raw) => raw.parse::<u16>().map_err(|_| invalid())?,
            None => {
                if tls {
                    443
                } else {
                    80
                }
            }
        };
        if port == 0 {
            return Err(invalid());
        }
        Ok(Endpoint {
            uri,
            host,
            port,
            tls,
        })
    }
    pub(crate) fn authorization(&self) -> Result<Option<HeaderValue>, Error> {
        match (&self.username, &self.secret_file) {
            (None, None) => Ok(None),
            (Some(user), Some(path)) => {
                if user.is_empty()
                    || user.len() > 64
                    || user.contains(':')
                    || user.bytes().any(|b| !b.is_ascii_graphic())
                {
                    return Err(Error::Configuration("invalid relay username"));
                }
                let mut secret = Vec::new();
                std::fs::File::open(path)
                    .map_err(|_| Error::Configuration("cannot read relay secret file"))?
                    .take(515)
                    .read_to_end(&mut secret)
                    .map_err(|_| Error::Configuration("cannot read relay secret file"))?;
                if secret.ends_with(b"\n") {
                    secret.pop();
                    if secret.ends_with(b"\r") {
                        secret.pop();
                    }
                }
                // Remote passwords need not match the local machine-secret minimum.
                if secret.is_empty()
                    || secret.len() > 512
                    || secret.iter().any(|b| !b.is_ascii_graphic())
                {
                    return Err(Error::Configuration("invalid relay password"));
                }
                let mut value = HeaderValue::from_str(&format!(
                    "Basic {}",
                    STANDARD.encode([user.as_bytes(), b":", &secret].concat())
                ))
                .map_err(|_| Error::Configuration("invalid relay authorization"))?;
                value.set_sensitive(true);
                Ok(Some(value))
            }
            _ => Err(Error::Configuration(
                "relay username and secret_file must be configured together",
            )),
        }
    }
}
pub(crate) fn validate(config: &Config) -> Result<(), Error> {
    if config.relays.len() > MAX_RELAYS
        || config.relays.len().saturating_mul(WORKER_RESERVATION)
            > config.limits.relay_allocation_budget
    {
        return Err(Error::Configuration(
            "relay count or allocation reservation exceeds limit",
        ));
    }
    let mut mounts = HashSet::new();
    for relay in &config.relays {
        let endpoint = relay.endpoint()?;
        if !config.mounts.iter().any(|m| m.path == relay.mount) || !mounts.insert(&relay.mount) {
            return Err(Error::Configuration(
                "relay requires a unique configured local mount",
            ));
        }
        for binding in [config.listen, config.admin_listen] {
            if endpoint.port == binding.port()
                && endpoint.host.parse::<std::net::IpAddr>().is_ok_and(|ip| {
                    ip == binding.ip() || (binding.ip().is_unspecified() && ip.is_loopback())
                })
            {
                return Err(Error::Configuration("relay cannot target this server"));
            }
        }
        if relay.username.is_some() != relay.secret_file.is_some()
            || relay.initial_backoff_ms == 0
            || relay.initial_backoff_ms > relay.max_backoff_ms
            || relay.jitter_percent > 50
            || [
                relay.connect_timeout_ms,
                relay.header_timeout_ms,
                relay.audio_timeout_ms,
                relay.initial_backoff_ms,
                relay.max_backoff_ms,
                relay.stable_connection_ms,
            ]
            .iter()
            .any(|n| !(1..=3_600_000).contains(n))
        {
            return Err(Error::Configuration(
                "invalid relay credentials or deadlines/backoff",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn urls_and_ownership_are_validated_without_secret_output() -> Result<(), Error> {
        for url in [
            "ftp://example.test/x",
            "http://u:p@example.test/x",
            "http://example.test:invalid/x",
            "http://example.test:0/x",
            "http://example.test/x#fragment",
            "http://example.test/a b",
        ] {
            assert!(
                RelayConfig {
                    url: url.into(),
                    ..Default::default()
                }
                .endpoint()
                .is_err(),
                "{url}"
            );
        }
        for (url, host, port, tls) in [
            ("http://127.0.0.1/a", "127.0.0.1", 80, false),
            (
                "https://example.test:8443/a?q=x",
                "example.test",
                8443,
                true,
            ),
            ("http://[::1]:8000/a", "::1", 8000, false),
        ] {
            let endpoint = RelayConfig {
                url: url.into(),
                ..Default::default()
            }
            .endpoint()?;
            assert_eq!(endpoint.host, host);
            assert_eq!(endpoint.port, port);
            assert_eq!(endpoint.tls, tls);
        }
        let mut config = Config::default();
        config.relays.push(RelayConfig {
            url: "http://example.test/live".into(),
            mount: "/missing".into(),
            ..Default::default()
        });
        assert!(validate(&config).is_err());
        config.mounts.push(crate::config::MountConfig {
            path: "/missing".into(),
            fallback: None,
            username: "source".into(),
            secret: Some("0123456789abcdef".into()),
            secret_file: None,
            listener_limit: None,
            access: None,
            source_access: None,
        });
        validate(&config)?;
        config.relays.push(config.relays[0].clone());
        assert!(validate(&config).is_err());
        config.relays.pop();
        config.limits.relay_allocation_budget = WORKER_RESERVATION - 1;
        assert!(validate(&config).is_err());
        Ok(())
    }
}
