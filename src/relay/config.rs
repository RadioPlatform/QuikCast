use crate::{config::Config, error::Error};
use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderValue, Uri};
use serde::Deserialize;
use std::{collections::HashSet, path::PathBuf};

// Separate from retained encoded-media accounting; includes per-worker transport/DNS staging.
pub(crate) const WORKER_RESERVATION: usize = 2 * 1024 * 1024;
pub(crate) const MAX_RELAYS: usize = 64;
pub(crate) const MAX_UPSTREAMS: usize = 8;

/// Which variant to follow when an HLS upstream offers several bitrates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HlsVariant {
    #[default]
    Highest,
    Lowest,
}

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
    /// Connect upstream only while someone is listening. The first listener
    /// wakes the relay and waits up to `wake_wait_ms` for audio; the relay
    /// disconnects after `idle_timeout_ms` without listeners.
    pub on_demand: bool,
    /// Character set of the upstream's in-stream ICY titles. Default UTF-8.
    pub charset: Option<String>,
    pub idle_timeout_ms: u64,
    pub wake_wait_ms: u64,
    /// Follow upstream 3xx redirects, at most this many hops per attempt.
    /// Zero (default) preserves historical behavior: any 3xx fails the
    /// attempt. Credentials are never forwarded across origins.
    pub max_redirects: u8,
    /// Bitrate to follow when an HLS upstream lists several variants.
    pub hls_variant: HlsVariant,
    pub connect_timeout_ms: u64,
    pub header_timeout_ms: u64,
    pub audio_timeout_ms: u64,
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub stable_connection_ms: u64,
    pub jitter_percent: u8,
    /// Extra request headers set by Quikcast itself (replica announcements); never from TOML.
    #[serde(skip)]
    pub extra_headers: Vec<(String, String)>,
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
            on_demand: false,
            charset: None,
            idle_timeout_ms: 30_000,
            wake_wait_ms: 8_000,
            max_redirects: 0,
            hls_variant: HlsVariant::default(),
            connect_timeout_ms: 10_000,
            header_timeout_ms: 5_000,
            audio_timeout_ms: 10_000,
            initial_backoff_ms: 1_000,
            max_backoff_ms: 60_000,
            stable_connection_ms: 30_000,
            jitter_percent: 20,
            extra_headers: Vec::new(),
        }
    }
}

#[derive(Clone)]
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
            // Relay-level credentials are the default for upstreams that configure none.
            upstreams
                .iter()
                .map(|upstream| {
                    if upstream.username.is_none() && upstream.secret_file.is_none() {
                        UpstreamConfig {
                            url: upstream.url.clone(),
                            username: self.username.clone(),
                            secret_file: self.secret_file.clone(),
                        }
                    } else {
                        upstream.clone()
                    }
                })
                .collect()
        };
        let mut seen = HashSet::new();
        for (index, config) in configs.iter().enumerate() {
            let field = self.upstream_field(index);
            let endpoint = config
                .endpoint()
                .map_err(|e| e.context(self.upstream_url_field(index)))?;
            if !seen.insert(endpoint.uri) {
                return Err(Error::validation(
                    self.upstream_url_field(index),
                    "duplicate relay upstream URL",
                ));
            }
            if config.username.is_some() != config.secret_file.is_some() {
                return Err(Error::validation(
                    field,
                    "upstream username and secret_file must be configured together",
                ));
            }
        }
        Ok(configs)
    }
    pub(crate) fn upstream_url_field(&self, index: usize) -> String {
        if self.upstreams.is_some() {
            format!("upstreams[{index}].url")
        } else {
            self.upstream_field(index)
        }
    }
    pub(crate) fn upstream_field(&self, index: usize) -> String {
        if self.url.is_some() {
            "url".into()
        } else if self.urls.is_some() {
            format!("urls[{index}]")
        } else {
            format!("upstreams[{index}]")
        }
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
        Endpoint::parse(&self.url)
    }
}
impl Endpoint {
    /// Shared validation for configured URLs and redirect targets: HTTP/HTTPS
    /// authority with valid host, no embedded credentials or fragment.
    pub(crate) fn parse(url: &str) -> Result<Self, Error> {
        let invalid =
            || Error::Configuration("relay URL requires an HTTP/HTTPS authority and valid host");
        if url.len() > 2048 {
            return Err(Error::Configuration("relay URL exceeds 2048 bytes"));
        }
        if url.contains('#') {
            return Err(Error::Configuration(
                "relay URL must not contain a fragment",
            ));
        }
        if url.bytes().any(|b| !b.is_ascii_graphic()) {
            return Err(Error::Configuration(
                "relay URL must contain only printable non-space ASCII bytes",
            ));
        }
        let uri: Uri = url
            .parse()
            .map_err(|e| Error::caused("invalid relay URL", e))?;
        let tls = match uri.scheme_str() {
            Some("http") => false,
            Some("https") => true,
            _ => {
                return Err(Error::Configuration(
                    "unsupported relay URL scheme; expected http or https",
                ));
            }
        };
        let authority = uri.authority().ok_or_else(invalid)?;
        if authority.as_str().contains('@') {
            return Err(Error::Configuration(
                "relay URL must not embed credentials; use username and secret_file",
            ));
        }
        let host = uri
            .host()
            .ok_or_else(invalid)?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        if host.is_empty() || host.len() > 253 {
            return Err(Error::Configuration(
                "relay URL host must contain 1..=253 bytes",
            ));
        }
        tokio_rustls::rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|e| Error::caused("invalid relay URL host", e))?;
        let explicit_port = if authority.as_str().ends_with(']') {
            None
        } else {
            authority.as_str().rsplit_once(':').map(|(_, port)| port)
        };
        let port = match explicit_port {
            Some(raw) => raw
                .parse::<u16>()
                .map_err(|e| Error::caused("invalid relay URL port", e))?,
            None => {
                if tls {
                    443
                } else {
                    80
                }
            }
        };
        if port == 0 {
            return Err(Error::Configuration(
                "relay URL port must be greater than zero",
            ));
        }
        Ok(Endpoint {
            uri,
            host,
            port,
            tls,
        })
    }
}
impl UpstreamConfig {
    pub(crate) fn authorization(&self) -> Result<Option<HeaderValue>, Error> {
        match (&self.username, &self.secret_file) {
            (None, None) => Ok(None),
            (Some(user), Some(path)) => {
                if user.is_empty()
                    || user.len() > 64
                    || user.contains(':')
                    || user.bytes().any(|b| !b.is_ascii_graphic())
                {
                    return Err(Error::validation(
                        "username",
                        "must contain 1..=64 printable non-space bytes without colon",
                    ));
                }
                let secret = crate::secrets::read(path, "secret_file", 512)?;
                // Remote passwords need not match the local machine-secret minimum.
                if secret.is_empty()
                    || secret.len() > 512
                    || secret.iter().any(|b| !b.is_ascii_graphic())
                {
                    return Err(Error::validation(
                        "secret_file",
                        format!(
                            "{}: password must contain 1..=512 printable non-space bytes",
                            path.display()
                        ),
                    ));
                }
                let mut value = HeaderValue::from_str(&format!(
                    "Basic {}",
                    STANDARD.encode([user.as_bytes(), b":", &secret].concat())
                ))
                .map_err(|e| Error::caused("invalid relay authorization header", e))?;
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
            "relays/limits.relay_allocation_budget: relay count or allocation reservation exceeds limit",
        ));
    }
    let mut mounts = HashSet::new();
    for (index, relay) in config.relays.iter().enumerate() {
        validate_relay(config, relay, &mut mounts)
            .map_err(|e| e.context(format!("relays[{index}]")))?;
    }
    Ok(())
}
fn validate_relay(
    config: &Config,
    relay: &RelayConfig,
    mounts: &mut HashSet<String>,
) -> Result<(), Error> {
    let upstreams = relay.upstream_configs()?;
    if !config.mounts.iter().any(|m| m.path == relay.mount) || !mounts.insert(relay.mount.clone()) {
        return Err(Error::Configuration(
            "mount: relay requires a unique configured local mount",
        ));
    }
    for (index, upstream) in upstreams.into_iter().enumerate() {
        let endpoint = upstream
            .endpoint()
            .map_err(|e| e.context(relay.upstream_url_field(index)))?;
        if endpoint
            .host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_unspecified())
        {
            return Err(Error::validation(
                relay.upstream_url_field(index),
                "relay cannot target an unspecified address (0.0.0.0 or ::)",
            ));
        }
        for binding in [config.listen, config.admin_listen] {
            if endpoint.port == binding.port()
                && endpoint.host.parse::<std::net::IpAddr>().is_ok_and(|ip| {
                    ip == binding.ip() || (binding.ip().is_unspecified() && ip.is_loopback())
                })
            {
                return Err(Error::validation(
                    relay.upstream_url_field(index),
                    "relay cannot target this server",
                ));
            }
        }
    }
    if relay.username.is_some() != relay.secret_file.is_some() {
        return Err(Error::validation(
            "username/secret_file",
            "must be configured together",
        ));
    }
    if relay.initial_backoff_ms == 0 || relay.initial_backoff_ms > relay.max_backoff_ms {
        return Err(Error::validation(
            "initial_backoff_ms",
            "must be greater than zero and not exceed max_backoff_ms",
        ));
    }
    if relay.jitter_percent > 50 {
        return Err(Error::validation("jitter_percent", "must be 0..=50"));
    }
    if relay.max_redirects > 8 {
        return Err(Error::validation("max_redirects", "must be 0..=8"));
    }
    for (field, value) in [
        ("connect_timeout_ms", relay.connect_timeout_ms),
        ("header_timeout_ms", relay.header_timeout_ms),
        ("audio_timeout_ms", relay.audio_timeout_ms),
        ("initial_backoff_ms", relay.initial_backoff_ms),
        ("max_backoff_ms", relay.max_backoff_ms),
        ("stable_connection_ms", relay.stable_connection_ms),
        ("idle_timeout_ms", relay.idle_timeout_ms),
    ] {
        if !(1..=3_600_000).contains(&value) {
            return Err(Error::validation(field, "must be 1..=3600000 milliseconds"));
        }
    }
    if relay
        .charset
        .as_deref()
        .is_some_and(|label| crate::charset::lookup(label).is_none())
    {
        return Err(Error::validation(
            "charset",
            "unknown or unsupported character set (use e.g. UTF-8, ISO-8859-1, windows-1252)",
        ));
    }
    if relay.wake_wait_ms > 60_000 {
        return Err(Error::validation(
            "wake_wait_ms",
            "must be 0..=60000 milliseconds",
        ));
    }
    if relay.on_demand && relay.idle_timeout_ms < relay.wake_wait_ms {
        return Err(Error::validation(
            "idle_timeout_ms",
            "must not be shorter than wake_wait_ms",
        ));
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
        let inherited: RelayConfig = toml::from_str(
            "username='shared'\nsecret_file='shared'\n[[upstreams]]\nurl='https://a.example'\n[[upstreams]]\nurl='https://b.example'\nusername='two'\nsecret_file='two'",
        )?;
        let resolved = inherited.upstream_configs()?;
        assert_eq!(resolved[0].username.as_deref(), Some("shared"));
        assert_eq!(resolved[1].username.as_deref(), Some("two"));
        Ok(())
    }
    #[test]
    fn hls_variant_defaults_to_highest_and_rejects_unknown_values() -> Result<(), Error> {
        let default: RelayConfig =
            toml::from_str("mount='/radio'\nurl='http://a.example/live.m3u8'")?;
        assert_eq!(default.hls_variant, HlsVariant::Highest);
        let lowest: RelayConfig = toml::from_str("hls_variant='lowest'")?;
        assert_eq!(lowest.hls_variant, HlsVariant::Lowest);
        assert!(toml::from_str::<RelayConfig>("hls_variant='middle'").is_err());
        assert!(toml::from_str::<RelayConfig>("hls_variant='Highest'").is_err());
        Ok(())
    }
    #[test]
    fn redirect_budget_parses_and_rejects_overflow() -> Result<(), Error> {
        let parsed: RelayConfig =
            toml::from_str("mount='/radio'\nurl='http://a.example/live'\nmax_redirects=3")?;
        assert_eq!(parsed.max_redirects, 3);
        assert_eq!(RelayConfig::default().max_redirects, 0);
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
        config.relays.push(RelayConfig {
            mount: "/radio".into(),
            url: Some("http://a.example/live".into()),
            max_redirects: 8,
            ..Default::default()
        });
        validate(&config)?;
        config.relays[0].max_redirects = 9;
        assert!(validate(&config).is_err());
        Ok(())
    }
    #[test]
    fn unspecified_upstream_addresses_reject_before_bind() -> Result<(), Error> {
        for url in [
            "http://0.0.0.0:9090/live",
            "http://[::]:9090/live",
            "http://[::ffff:0.0.0.0]:9090/live",
        ] {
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
            config.relays.push(RelayConfig {
                mount: "/radio".into(),
                url: Some(url.into()),
                ..Default::default()
            });
            let error = validate(&config).err().ok_or(Error::StateUnavailable)?;
            assert!(error.to_string().contains("unspecified"), "{url}: {error}");
        }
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
        validate(&config)?;
        config.relays.push(config.relays[0].clone());
        assert!(validate(&config).is_err());
        config.relays.pop();
        config.limits.relay_allocation_budget = WORKER_RESERVATION - 1;
        assert!(validate(&config).is_err());
        Ok(())
    }
}
