use crate::{config::Config, error::Error};
use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderValue, Uri};
use serde::Deserialize;
use std::{collections::HashSet, io::Read, path::PathBuf};

// Separate from retained encoded-media accounting; includes per-worker transport/DNS staging.
pub(crate) const WORKER_RESERVATION: usize = 2 * 1024 * 1024;
pub(crate) const MAX_RELAYS: usize = 16;
pub(crate) const MAX_UPSTREAMS: usize = 8;

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayConfig {
    pub mount: String,
    pub url: Option<String>,
    pub urls: Option<Vec<String>>,
    pub upstreams: Option<Vec<UpstreamConfig>>,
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
            url: None,
            urls: None,
            upstreams: None,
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
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamConfig {
    pub url: String,
    pub username: Option<String>,
    pub secret_file: Option<PathBuf>,
}
impl RelayConfig {
    pub(crate) fn upstream_configs(&self) -> Result<Vec<UpstreamConfig>, Error> {
        if usize::from(self.url.is_some())
            + usize::from(self.urls.is_some())
            + usize::from(self.upstreams.is_some())
            != 1
        {
            return Err(Error::Configuration(
                "specify exactly one relay url, urls or upstreams",
            ));
        }
        let configs = if let Some(url) = &self.url {
            vec![UpstreamConfig {
                url: url.clone(),
                username: self.username.clone(),
                secret_file: self.secret_file.clone(),
            }]
        } else if let Some(urls) = &self.urls {
            if urls.is_empty() || urls.len() > MAX_UPSTREAMS {
                return Err(Error::Configuration(
                    "configure one to eight relay upstreams",
                ));
            }
            urls.iter()
                .map(|url| UpstreamConfig {
                    url: url.clone(),
                    username: self.username.clone(),
                    secret_file: self.secret_file.clone(),
                })
                .collect()
        } else {
            let upstreams = self.upstreams.as_ref().ok_or(Error::StateUnavailable)?;
            if upstreams.is_empty() || upstreams.len() > MAX_UPSTREAMS {
                return Err(Error::Configuration(
                    "configure one to eight relay upstreams",
                ));
            }
            if self.username.is_some() || self.secret_file.is_some() {
                return Err(Error::Configuration(
                    "structured upstreams cannot use relay-level credentials",
                ));
            }
            upstreams.clone()
        };
        let mut seen = HashSet::new();
        for config in &configs {
            let endpoint = config.endpoint()?;
            if !seen.insert(endpoint.uri) {
                return Err(Error::Configuration("duplicate relay upstream URL"));
            }
            if config.username.is_some() != config.secret_file.is_some() {
                return Err(Error::Configuration(
                    "upstream username and secret_file must be configured together",
                ));
            }
        }
        Ok(configs)
    }
    #[cfg(test)]
    pub(crate) fn endpoint(&self) -> Result<Endpoint, Error> {
        self.upstream_configs()?
            .first()
            .ok_or(Error::StateUnavailable)?
            .endpoint()
    }
}
impl UpstreamConfig {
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
        let upstreams = relay.upstream_configs()?;
        if !config.mounts.iter().any(|m| m.path == relay.mount) || !mounts.insert(&relay.mount) {
            return Err(Error::Configuration(
                "relay requires a unique configured local mount",
            ));
        }
        for upstream in upstreams {
            let endpoint = upstream.endpoint()?;
            for binding in [config.listen, config.admin_listen] {
                if endpoint.port == binding.port()
                    && endpoint.host.parse::<std::net::IpAddr>().is_ok_and(|ip| {
                        ip == binding.ip() || (binding.ip().is_unspecified() && ip.is_loopback())
                    })
                {
                    return Err(Error::Configuration("relay cannot target this server"));
                }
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
    fn ordered_upstream_models_bounds_and_exclusivity() -> Result<(), Error> {
        let legacy: RelayConfig = toml::from_str("mount='/radio'\nurl='https://a.example/live'")?;
        assert_eq!(legacy.upstream_configs()?.len(), 1);
        let multi: RelayConfig = toml::from_str(
            "mount='/radio'\nurls=['https://b.example/live','https://a.example/live']",
        )?;
        let candidates = multi.upstream_configs()?;
        assert!(candidates[0].url.contains("b.example"));
        assert!(candidates[1].url.contains("a.example"));
        for invalid in [
            "",
            "url=''",
            "urls=[]",
            "upstreams=[]",
            "url='https://a.example'\nurls=['https://b.example']",
            "url=''\nurls=['https://b.example']",
            "url='https://a.example'\nupstreams=[{url='https://b.example'}]",
            "urls=['https://a.example']\nupstreams=[{url='https://b.example'}]",
            "urls=['https://a.example','https://a.example']",
            "urls=['https://good.example','ftp://bad.example']",
            "urls=['https://good.example','https://user:password@bad.example']",
            "upstreams=[{url='https://a.example',username='remote'}]",
            "username='shared'\nsecret_file='shared'\nupstreams=[{url='https://a.example'}]",
        ] {
            let config: RelayConfig = toml::from_str(invalid)?;
            assert!(config.upstream_configs().is_err(), "invalid list accepted");
        }
        let mut maximum = RelayConfig {
            urls: Some(
                (0..MAX_UPSTREAMS)
                    .map(|i| format!("http://origin{i}.example/live"))
                    .collect(),
            ),
            ..Default::default()
        };
        assert_eq!(maximum.upstream_configs()?.len(), MAX_UPSTREAMS);
        maximum
            .urls
            .as_mut()
            .ok_or(Error::StateUnavailable)?
            .push("https://extra.example/live".into());
        assert!(maximum.upstream_configs().is_err());
        let structured: RelayConfig = toml::from_str(
            "[[upstreams]]\nurl='https://a.example'\nusername='one'\nsecret_file='one'\n[[upstreams]]\nurl='https://b.example'\nusername='two'\nsecret_file='two'",
        )?;
        assert_eq!(
            structured.upstream_configs()?[1].username.as_deref(),
            Some("two")
        );
        Ok(())
    }
    #[test]
    fn secondary_upstream_self_target_rejects_before_bind() -> Result<(), Error> {
        let mut config = Config::default();
        config.mounts.push(crate::config::MountConfig {
            path: "/radio".into(),
            fallback: None,
            username: "source".into(),
            secret: Some("0123456789abcdef".into()),
            secret_file: None,
            listener_limit: None,
            access: None,
            source_access: None,
            listener_auth: Default::default(),
        });
        config.relays.push(RelayConfig {
            mount: "/radio".into(),
            urls: Some(vec![
                "http://origin.example/live".into(),
                format!("http://{}/radio", config.listen),
            ]),
            ..Default::default()
        });
        assert!(validate(&config).is_err());
        Ok(())
    }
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
                    url: Some(url.into()),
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
                url: Some(url.into()),
                ..Default::default()
            }
            .endpoint()?;
            assert_eq!(endpoint.host, host);
            assert_eq!(endpoint.port, port);
            assert_eq!(endpoint.tls, tls);
        }
        let mut config = Config::default();
        config.relays.push(RelayConfig {
            url: Some("http://example.test/live".into()),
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
            listener_auth: Default::default(),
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
