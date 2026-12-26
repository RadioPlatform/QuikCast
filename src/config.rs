use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::Read,
    net::SocketAddr,
    path::Path,
};

use crate::{auth::Credential, error::Error};

pub(crate) const CHUNK_BYTES: usize = 16 * 1024;
pub(crate) const HEADER_BYTES: usize = 16 * 1024;
pub(crate) const MAX_HEADERS: usize = 64;

pub use crate::tls::TlsConfig;
pub use crate::trusted_proxies::{TrustedProxiesConfig, TrustedProxyProvider};

pub use crate::access::{AccessConfig, AccessPolicyConfig};
pub use crate::listener_auth::ListenerAuthConfig;
pub use crate::relay::config::{HlsVariant, RelayConfig, UpstreamConfig};
pub use crate::replica::{PrimaryConfig, ReplicaConfig};
pub use crate::source_access::SourceAccessConfig;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub listen: SocketAddr,
    pub admin_listen: SocketAddr,
    pub log_filter: String,
    pub limits: Limits,
    #[serde(alias = "mount")]
    pub mounts: Vec<MountConfig>,
    pub sources: SourcesConfig,
    #[serde(alias = "relay")]
    pub relays: Vec<RelayConfig>,
    pub primary: Option<PrimaryConfig>,
    pub replica: Option<ReplicaConfig>,
    /// Adaptive streaming (HLS and DASH). `[hls]` is the old name for this table.
    #[serde(rename = "adaptive", alias = "hls")]
    pub hls: Option<crate::hls::HlsConfig>,
    pub management: Option<ManagementConfig>,
    pub icecast_admin: Option<IcecastAdminConfig>,
    #[serde(alias = "console")]
    pub ui: UiConfig,
    pub trusted_proxies: TrustedProxiesConfig,
    pub tls: Option<TlsConfig>,
    pub access: Option<AccessConfig>,
    /// Extra HTTP response headers on every response from the public listener.
    pub headers: BTreeMap<String, String>,
    /// Keep listeners connected, hearing silence, while a mount has no source.
    pub silence: SilenceConfig,
}

/// Defaults for the silence that keeps listeners connected while a mount has no source.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SilenceConfig {
    /// Turn silence on for every mount. A mount's own `silence` setting overrides this.
    pub enabled: bool,
    /// `"mp3"` or `"aac"`, used until a mount's source has been heard once.
    pub format: String,
    /// Sample rate in Hz of that silence.
    pub sample_rate: u32,
    /// 1 or 2.
    pub channels: u8,
    /// An MP3 or AAC (ADTS) file to play in a loop instead of silence, for every mount that has
    /// silence turned on.
    pub file: Option<std::path::PathBuf>,
}
impl Default for SilenceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            format: "mp3".into(),
            sample_rate: 44100,
            channels: 2,
            file: None,
        }
    }
}
impl SilenceConfig {
    /// What a mount plays while it has no source, or `None` when it plays nothing.
    pub(crate) fn for_mount(
        &self,
        mount: &MountConfig,
    ) -> Result<Option<crate::silence::Setting>, Error> {
        let file = mount.silence_file.as_ref().or(self.file.as_ref());
        let wanted = mount
            .silence
            .unwrap_or(self.enabled || mount.silence_file.is_some());
        if !wanted {
            return Ok(None);
        }
        let format = mount.silence_format.as_deref().unwrap_or(&self.format);
        Ok(Some(crate::silence::Setting {
            format: crate::silence::Format::parse(format, self.sample_rate, self.channels)?,
            track: file
                .map(|path| crate::silence::Track::load(path).map(std::sync::Arc::new))
                .transpose()?,
        }))
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: ([127, 0, 0, 1], 8000).into(),
            admin_listen: ([127, 0, 0, 1], 9090).into(),
            log_filter: "quikcast=info".into(),
            limits: Limits::default(),
            mounts: Vec::new(),
            sources: SourcesConfig::default(),
            relays: Vec::new(),
            primary: None,
            replica: None,
            hls: None,
            management: None,
            icecast_admin: None,
            ui: UiConfig::default(),
            trusted_proxies: TrustedProxiesConfig::default(),
            tls: None,
            access: None,
            headers: BTreeMap::new(),
            silence: SilenceConfig::default(),
        }
    }
}

/// Upper bound accepted for a source bitrate limit, in kbit/s.
pub(crate) const MAX_BITRATE_KBPS_CEILING: u32 = 1_000_000;

/// Hard ceiling for `limits.max_mounts`.
pub(crate) const MAX_MOUNTS_CEILING: usize = 1024;

/// Hard ceiling for `limits.max_connections`.
pub(crate) const MAX_CONNECTIONS_CEILING: usize = 500_000;

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub ring_bytes: usize,
    pub ring_entries: usize,
    pub join_bytes: usize,
    pub flac_initialization_bytes: usize,
    pub flac_frame_bytes: usize,
    pub max_connections: usize,
    pub max_handshakes: usize,
    pub max_mounts: usize,
    pub max_listeners: usize,
    pub listeners_per_mount: usize,
    pub retained_audio_budget: usize,
    pub relay_allocation_budget: usize,
    pub header_timeout_ms: u64,
    pub source_timeout_ms: u64,
    pub write_timeout_ms: u64,
    pub shutdown_timeout_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ring_bytes: 4 * 1024 * 1024,
            ring_entries: 4096,
            join_bytes: 64 * 1024,
            flac_initialization_bytes: 64 * 1024,
            flac_frame_bytes: 1024 * 1024,
            max_connections: 12000,
            max_handshakes: 128,
            max_mounts: 64,
            max_listeners: 10000,
            listeners_per_mount: 10000,
            // A ceiling for startup arithmetic, not a preallocation. Large enough that the
            // default of 64 mounts fits alongside the default 10,000 listeners.
            retained_audio_budget: 2 * 1024 * 1024 * 1024,
            relay_allocation_budget: 32 * 1024 * 1024,
            header_timeout_ms: 5000,
            source_timeout_ms: 10000,
            write_timeout_ms: 10000,
            shutdown_timeout_ms: 10000,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountConfig {
    #[serde(default)]
    pub listener_auth: ListenerAuthConfig,
    pub path: String,
    /// Canonical configured continuous mount used when this mount is unavailable.
    pub fallback: Option<String>,
    #[serde(default = "source_username")]
    pub username: String,
    pub secret: Option<String>,
    pub secret_file: Option<std::path::PathBuf>,
    /// None inherits the global per-mount default; zero means unlimited locally.
    pub listener_limit: Option<usize>,
    #[serde(default)]
    pub access: Option<AccessPolicyConfig>,
    #[serde(default)]
    pub source_access: Option<SourceAccessConfig>,
    /// When this mount is full, serve new listeners from its fallback instead of refusing them.
    #[serde(default)]
    pub fallback_when_full: bool,
    /// Character set of metadata updates for this mount. Default UTF-8.
    #[serde(default)]
    pub charset: Option<String>,
    /// Seconds a listener may stay connected before being disconnected. Zero is unlimited.
    #[serde(default)]
    pub max_listener_duration: u64,
    /// Leave this mount's listener count off the public status page.
    #[serde(default)]
    pub hide_listener_count: bool,
    /// Highest source bitrate in kbit/s this mount accepts. Unset inherits
    /// `[sources] max_bitrate_kbps`; zero means unlimited.
    #[serde(default)]
    pub max_bitrate_kbps: Option<u32>,
    /// Audio file played to each new listener before the live stream (MP3 or AAC).
    #[serde(default)]
    pub intro: Option<std::path::PathBuf>,
    /// Play silence to listeners while this mount has no source, so their connections stay open.
    /// Unset follows `[silence] enabled`.
    #[serde(default)]
    pub silence: Option<bool>,
    /// `"mp3"` or `"aac"`: the silence to play until a source has been heard. Unset follows
    /// `[silence] format`. Once a source has played, its own format is used.
    #[serde(default)]
    pub silence_format: Option<String>,
    /// An MP3 or AAC (ADTS) file to play in a loop instead of generated silence. Setting it
    /// turns silence on for this mount unless `silence = false`.
    #[serde(default)]
    pub silence_file: Option<std::path::PathBuf>,
    /// Extra HTTP response headers for listeners of this mount. They replace the
    /// global `[headers]` and Quikcast's own value of the same name.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Station description for an encoder on this mount that sends none. Unset follows
    /// `[sources.defaults]`.
    #[serde(default)]
    pub description: Option<String>,
    /// Station genre, as `description`.
    #[serde(default)]
    pub genre: Option<String>,
}

/// Most custom headers one table may set.
pub(crate) const MAX_CUSTOM_HEADERS: usize = 32;
/// Longest custom header value, in bytes.
pub(crate) const MAX_CUSTOM_HEADER_VALUE: usize = 4096;
/// Headers Quikcast must control itself: message framing, the connection, the media
/// type and ICY interval clients decode with, redirects, authentication, sessions and
/// the server's identity.
const RESERVED_HEADERS: &[&str] = &[
    "connection",
    "content-encoding",
    "content-length",
    "content-range",
    "content-type",
    "date",
    "icy-metaint",
    "keep-alive",
    "location",
    "proxy-connection",
    "server",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "www-authenticate",
];

/// Validate a `headers` table and turn it into a header map. `field` names it in errors.
pub(crate) fn custom_headers(
    table: &BTreeMap<String, String>,
    field: &str,
) -> Result<http::HeaderMap, Error> {
    if table.len() > MAX_CUSTOM_HEADERS {
        return Err(Error::validation(
            field,
            format!("at most {MAX_CUSTOM_HEADERS} headers"),
        ));
    }
    let mut headers = http::HeaderMap::with_capacity(table.len());
    for (name, value) in table {
        let header = http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            Error::validation(format!("{field}.{name:?}"), "not a valid header name")
        })?;
        if RESERVED_HEADERS.contains(&header.as_str()) {
            return Err(Error::validation(
                format!("{field}.{name:?}"),
                "Quikcast sets this header itself; it cannot be overridden",
            ));
        }
        if value.len() > MAX_CUSTOM_HEADER_VALUE {
            return Err(Error::validation(
                format!("{field}.{name:?}"),
                format!("value exceeds {MAX_CUSTOM_HEADER_VALUE} bytes"),
            ));
        }
        // Visible ASCII, spaces and tabs only: no line breaks or other control bytes.
        let printable = value
            .bytes()
            .all(|b| b == b'\t' || (b' '..=b'~').contains(&b));
        let value = http::HeaderValue::from_str(value)
            .ok()
            .filter(|_| printable)
            .ok_or_else(|| {
                Error::validation(
                    format!("{field}.{name:?}"),
                    "value must be printable ASCII without line breaks",
                )
            })?;
        if headers.insert(header, value).is_some() {
            return Err(Error::validation(
                format!("{field}.{name:?}"),
                "duplicate header (names are case-insensitive)",
            ));
        }
    }
    Ok(headers)
}

/// Set each custom header on a response, replacing any value already there.
pub(crate) fn apply_headers(custom: &http::HeaderMap, response: &mut http::HeaderMap) {
    for (name, value) in custom {
        response.insert(name.clone(), value.clone());
    }
}

/// Global continuous-source admission; defaults contain descriptive metadata only.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourcesConfig {
    pub allow_dynamic_mounts: bool,
    /// Default highest source bitrate in kbit/s for every mount. Zero means unlimited.
    pub max_bitrate_kbps: u32,
    pub username: Option<String>,
    pub secret: Option<String>,
    pub secret_file: Option<std::path::PathBuf>,
    pub defaults: SourceDefaults,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourceDefaults {
    pub name: Option<String>,
    pub description: Option<String>,
    pub genre: Option<String>,
    pub url: Option<String>,
    pub public: Option<bool>,
}
/// The bitrate limit a mount enforces: its own setting, else the global default. Zero is
/// unlimited and becomes `None`.
pub(crate) fn effective_bitrate_limit(mount: Option<u32>, global: u32) -> Option<u32> {
    Some(mount.unwrap_or(global)).filter(|kbps| *kbps > 0)
}

impl SourcesConfig {
    pub(crate) fn credential(&self) -> Result<Option<Credential>, Error> {
        if self.username.is_none() && self.secret.is_none() && self.secret_file.is_none() {
            if self.allow_dynamic_mounts {
                return Err(Error::validation(
                    "sources",
                    "dynamic mounts require usable global source credentials",
                ));
            }
            return Ok(None);
        }
        load_credential(
            self.username.as_deref().unwrap_or("source"),
            &self.secret,
            &self.secret_file,
        )
        .map(Some)
        .map_err(|e| e.context("sources"))
    }
}
impl SourceDefaults {
    pub(crate) fn headers(&self) -> Result<http::HeaderMap, Error> {
        station_headers(
            "sources.defaults",
            [&self.name, &self.description, &self.genre, &self.url],
            self.public,
        )
    }
}
/// Configured station text as the `icy-*` headers listeners receive. `table` names the
/// configuration table in errors.
fn station_headers(
    table: &str,
    [name, description, genre, url]: [&Option<String>; 4],
    public: Option<bool>,
) -> Result<http::HeaderMap, Error> {
    let mut headers = http::HeaderMap::new();
    for (field, header, value) in [
        ("name", "ice-name", name),
        ("description", "ice-description", description),
        ("genre", "ice-genre", genre),
        ("url", "ice-url", url),
    ] {
        if let Some(value) = value {
            headers.insert(
                header,
                http::HeaderValue::from_str(value).map_err(|e| {
                    Error::caused(format!("{table}.{field}: invalid metadata header"), e)
                })?,
            );
        }
    }
    if let Some(public) = public {
        headers.insert(
            "ice-public",
            http::HeaderValue::from_static(if public { "1" } else { "0" }),
        );
    }
    Ok(crate::protocol::SourceMetadata::from_headers(&headers)
        .map_err(|e| e.context(table.to_owned()))?
        .headers)
}

fn source_username() -> String {
    "source".into()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|file| file.take(128 * 1024 + 1).read_to_end(&mut bytes))
            .map_err(|e| {
                Error::caused(
                    format!("failed to read configuration {}", path.display()),
                    e,
                )
            })?;
        if bytes.len() > 128 * 1024 {
            return Err(Error::validation("configuration", "exceeds 128 KiB")
                .context(format!("failed to read configuration {}", path.display())));
        }
        let text = std::str::from_utf8(&bytes).map_err(|e| {
            Error::caused(
                format!("failed to decode configuration {} as UTF-8", path.display()),
                e,
            )
        })?;
        if let Ok(table) = text.parse::<toml::Table>() {
            let (adaptive, old) = (table.contains_key("adaptive"), table.contains_key("hls"));
            if adaptive && old {
                return Err(Error::Configuration(
                    "[adaptive] and [hls] are the same table; remove [hls], its old name",
                ));
            }
            if old {
                tracing::warn!("[hls] is deprecated: rename the table to [adaptive]");
            }
        }
        // These are the same two stages used by toml::from_str. Keeping them
        // separate identifies syntax failures versus schema/type failures.
        let deserializer = toml::de::Deserializer::parse(text).map_err(|e| {
            Error::toml(e, text).context(format!(
                "failed to parse configuration {} (TOML syntax)",
                path.display()
            ))
        })?;
        let mut config = Self::deserialize(deserializer).map_err(|e| {
            Error::toml(e, text).context(format!(
                "failed to deserialize configuration {} (schema)",
                path.display()
            ))
        })?;
        if let Some(parent) = path.parent() {
            if let Some(file) = &mut config.sources.secret_file {
                *file = parent.join(&*file);
            }
            if let Some(file) = &mut config.silence.file {
                *file = parent.join(&*file);
            }
            for mount in &mut config.mounts {
                mount.listener_auth.resolve(parent);
                if let Some(file) = &mut mount.secret_file {
                    *file = parent.join(&*file);
                }
                if let Some(file) = &mut mount.intro {
                    *file = parent.join(&*file);
                }
                if let Some(file) = &mut mount.silence_file {
                    *file = parent.join(&*file);
                }
                if let Some(access) = &mut mount.access {
                    access.resolve(parent);
                }
                if let Some(source_access) = &mut mount.source_access {
                    source_access.resolve(parent);
                }
            }
        }
        if let (Some(parent), Some(hls)) = (path.parent(), &mut config.hls) {
            for auth in hls.listener_auth.values_mut() {
                auth.resolve(parent);
            }
        }
        if let (Some(parent), Some(hls)) = (path.parent(), &mut config.hls)
            && let Some(file) = &mut hls.secret_file
        {
            *file = parent.join(&*file);
        }
        if let (Some(parent), Some(hls)) = (path.parent(), &mut config.hls)
            && let Some(directory) = &mut hls.directory
        {
            *directory = parent.join(&*directory);
        }
        if let (Some(parent), Some(management)) = (path.parent(), &mut config.management)
            && let Some(file) = &mut management.token_file
        {
            *file = parent.join(&*file);
        }
        if let (Some(parent), Some(icecast)) = (path.parent(), &mut config.icecast_admin)
            && let Some(file) = &mut icecast.password_file
        {
            *file = parent.join(&*file);
        }
        if let (Some(parent), Some(file)) = (path.parent(), &mut config.ui.password_file) {
            *file = parent.join(&*file);
        }
        if let Some(parent) = path.parent() {
            for relay in &mut config.relays {
                if let Some(upstreams) = &mut relay.upstreams {
                    for upstream in upstreams {
                        if let Some(file) = &mut upstream.secret_file {
                            *file = parent.join(&*file);
                        }
                    }
                }
                if let Some(file) = &mut relay.secret_file {
                    *file = parent.join(&*file);
                }
            }
        }
        if let Some(parent) = path.parent() {
            if let Some(file) = config
                .primary
                .as_mut()
                .and_then(|primary| primary.secret_file.as_mut())
            {
                *file = parent.join(&*file);
            }
            if let Some(file) = config
                .replica
                .as_mut()
                .and_then(|replica| replica.secret_file.as_mut())
            {
                *file = parent.join(&*file);
            }
        }
        if let (Some(parent), Some(tls)) = (path.parent(), &mut config.tls) {
            tls.resolve(parent);
        }
        if let (Some(parent), Some(access)) = (path.parent(), &mut config.access) {
            access.policy.resolve(parent);
            if let Some(file) = &mut access.asn_database {
                *file = parent.join(&*file);
            }
            for file in [
                &mut access.geoip_database,
                &mut access.rules_file,
                &mut access.rules_cache_dir,
            ]
            .into_iter()
            .flatten()
            {
                *file = parent.join(&*file);
            }
        }
        Ok(config)
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        let l = &self.limits;
        let source_credential = self.sources.credential()?;
        self.sources.defaults.headers()?;
        custom_headers(&self.headers, "headers")?;
        crate::relay::config::validate(self)?;
        self.trusted_proxies.prepare()?;
        if let Some(hls) = &self.hls {
            hls.validate().map_err(|e| e.context("adaptive"))?;
        }
        if self.mounts.is_empty()
            && self.hls.is_none()
            && self.replica.is_none()
            && source_credential.is_none()
        {
            return Err(Error::Configuration(
                "mounts: configure at least one mount, HLS, a [replica], or global source credentials",
            ));
        }
        if self.mounts.len() > self.limits.max_mounts {
            return Err(Error::validation(
                "mounts",
                format!(
                    "{} static mounts configured but limits.max_mounts is {}; raise limits.max_mounts (and limits.retained_audio_budget if startup then asks for it)",
                    self.mounts.len(),
                    self.limits.max_mounts,
                ),
            ));
        }
        let remote = self.management.as_ref().is_some_and(|m| m.allow_remote);
        if !self.admin_listen.ip().is_loopback() && !remote {
            return Err(Error::Configuration(
                "admin_listen: admin listener must bind loopback unless [management] allow_remote = true is set (then a management token of at least 32 bytes is required; prefer a TLS-terminating proxy or private network)",
            ));
        }
        if let Some(management) = &self.management {
            management.validate(self.tls.is_some())?;
        }
        if let Some(icecast) = &self.icecast_admin {
            icecast.credential()?;
        }
        if self.listen == self.admin_listen && self.listen.port() != 0 {
            return Err(Error::Configuration(
                "listen/admin_listen: public and administrative bindings must differ",
            ));
        }
        for (invalid, field, reason) in [
            (
                l.ring_bytes == 0,
                "limits.ring_bytes",
                "must be greater than zero",
            ),
            (
                !(42..=256 * 1024).contains(&l.flac_initialization_bytes),
                "limits.flac_initialization_bytes",
                "must be 42..=262144 bytes",
            ),
            (
                !(16..=4 * 1024 * 1024).contains(&l.flac_frame_bytes),
                "limits.flac_frame_bytes",
                "must be 16..=4194304 bytes",
            ),
            (
                l.ring_entries == 0 || l.ring_entries > 65536,
                "limits.ring_entries",
                "must be 1..=65536",
            ),
            (
                l.join_bytes > l.ring_bytes,
                "limits.join_bytes",
                "must not exceed limits.ring_bytes",
            ),
            (
                !(1..=MAX_CONNECTIONS_CEILING).contains(&l.max_connections),
                "limits.max_connections",
                "must be 1..=500000",
            ),
            (
                l.max_handshakes == 0 || l.max_handshakes > l.max_connections,
                "limits.max_handshakes",
                "must be greater than zero and not exceed limits.max_connections",
            ),
            (
                !(1..=MAX_MOUNTS_CEILING).contains(&l.max_mounts),
                "limits.max_mounts",
                "must be 1..=1024",
            ),
            (
                l.max_listeners == 0 || l.max_listeners > l.max_connections,
                "limits.max_listeners",
                "must be greater than zero and not exceed limits.max_connections",
            ),
            (
                l.listeners_per_mount > l.max_listeners,
                "limits.listeners_per_mount",
                "must not exceed limits.max_listeners",
            ),
            (
                !(1..=3_600_000).contains(&l.header_timeout_ms),
                "limits.header_timeout_ms",
                "must be 1..=3600000 milliseconds",
            ),
            (
                !(1..=3_600_000).contains(&l.source_timeout_ms),
                "limits.source_timeout_ms",
                "must be 1..=3600000 milliseconds",
            ),
            (
                !(1..=3_600_000).contains(&l.write_timeout_ms),
                "limits.write_timeout_ms",
                "must be 1..=3600000 milliseconds",
            ),
            (
                !(1..=3_600_000).contains(&l.shutdown_timeout_ms),
                "limits.shutdown_timeout_ms",
                "must be 1..=3600000 milliseconds",
            ),
        ] {
            if invalid {
                return Err(Error::validation(field, reason));
            }
        }
        let capacity = l.dynamic_capacity(self.mounts.len()).map_err(|e| match e {
            Error::ConfigValidation { .. } => e,
            e => e.context("limits.retained_audio_budget"),
        })?;
        if self.sources.allow_dynamic_mounts && capacity == 0 {
            return Err(Error::Configuration(
                "sources.allow_dynamic_mounts: limits.retained_audio_budget has no dynamic mount capacity",
            ));
        }
        let mut seen = HashSet::new();
        if self.sources.max_bitrate_kbps > MAX_BITRATE_KBPS_CEILING {
            return Err(Error::validation(
                "sources.max_bitrate_kbps",
                "must be at most 1000000 (zero is unlimited)",
            ));
        }
        for (index, mount) in self.mounts.iter().enumerate() {
            if mount
                .max_bitrate_kbps
                .is_some_and(|limit| limit > MAX_BITRATE_KBPS_CEILING)
            {
                return Err(Error::validation(
                    format!("mounts[{index}].max_bitrate_kbps"),
                    "must be at most 1000000 (zero is unlimited)",
                ));
            }
            if mount
                .listener_limit
                .is_some_and(|limit| limit > l.max_listeners)
            {
                return Err(Error::validation(
                    format!("mounts[{index}].listener_limit"),
                    "exceeds limits.max_listeners",
                ));
            }
            if !crate::protocol::valid_mount_path(&mount.path).map_err(|e| {
                e.context(format!(
                    "mounts[{index}].path: invalid mount path {:?}",
                    mount.path
                ))
            })? {
                let reason = if crate::protocol::canonical_path(&mount.path)
                    .is_ok_and(|path| path != mount.path)
                {
                    "mount path must be canonical"
                } else {
                    "mount path must not be root or use a reserved route"
                };
                return Err(Error::validation(format!("mounts[{index}].path"), reason));
            }
            if !seen.insert(&mount.path) {
                return Err(Error::validation(
                    format!("mounts[{index}].path"),
                    format!("duplicate canonical mount {:?}", mount.path),
                ));
            }
            if mount.fallback_when_full && mount.fallback.is_none() {
                return Err(Error::validation(
                    format!("mounts[{index}].fallback_when_full"),
                    "requires a fallback mount",
                ));
            }
            if let Some(charset) = &mount.charset
                && crate::charset::lookup(charset).is_none()
            {
                return Err(Error::validation(
                    format!("mounts[{index}].charset"),
                    "unknown or unsupported character set (use e.g. UTF-8, ISO-8859-1, windows-1252)",
                ));
            }
            if mount.max_listener_duration > crate::intro::MAX_LISTENER_DURATION {
                return Err(Error::validation(
                    format!("mounts[{index}].max_listener_duration"),
                    "must be 0..=31536000 seconds",
                ));
            }
            custom_headers(&mount.headers, &format!("mounts[{index}].headers"))?;
            mount.station_headers(index)?;
            self.silence
                .for_mount(mount)
                .map_err(|e| e.context(format!("mounts[{index}].silence")))?;
            if let Some(path) = &mount.intro {
                crate::intro::Intro::load(path)
                    .map_err(|e| e.context(format!("mounts[{index}].intro")))?;
            }
            if mount.secret.is_some() && mount.secret_file.is_some() {
                return Err(Error::validation(
                    format!("mounts[{index}]"),
                    "secret and secret_file cannot both be configured",
                ));
            }
            if mount.secret.is_none() && mount.secret_file.is_none() && source_credential.is_none()
            {
                return Err(Error::validation(
                    format!("mounts[{index}]"),
                    "specify secret or secret_file, or usable global source credentials",
                ));
            }
        }
        crate::fallback::chains(&self.mounts)?;
        Ok(())
    }
}

impl MountConfig {
    pub(crate) fn credential(&self) -> Result<Credential, Error> {
        load_credential(&self.username, &self.secret, &self.secret_file)
    }
    /// The headers this mount's own station keys set, over `[sources.defaults]`.
    pub(crate) fn station_headers(&self, index: usize) -> Result<http::HeaderMap, Error> {
        station_headers(
            &format!("mounts[{index}]"),
            [&None, &self.description, &self.genre, &None],
            None,
        )
    }
}

pub(crate) fn load_credential(
    username: &str,
    secret: &Option<String>,
    secret_file: &Option<std::path::PathBuf>,
) -> Result<Credential, Error> {
    let bytes = match (secret, secret_file) {
        (Some(secret), None) => secret.as_bytes().to_vec(),
        (None, Some(path)) => crate::secrets::read(path, "secret_file", 512)?,
        (Some(_), Some(_)) => {
            return Err(Error::validation(
                "secret/secret_file",
                "secret and secret_file cannot both be configured",
            ));
        }
        (None, None) => {
            return Err(Error::validation(
                "secret/secret_file",
                "a usable credential secret is required",
            ));
        }
    };
    Credential::new(username, &bytes).map_err(|e| match secret_file {
        Some(path) => e.context(format!("secret_file: {}", path.display())),
        None => e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn configured() -> Config {
        Config {
            mounts: vec![MountConfig {
                path: "/radio.mp3".into(),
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
            }],
            ..Config::default()
        }
    }
    #[test]
    fn bitrate_limit_resolves_mount_over_global_and_zero_is_unlimited() {
        assert_eq!(effective_bitrate_limit(None, 0), None);
        assert_eq!(effective_bitrate_limit(None, 128), Some(128));
        assert_eq!(effective_bitrate_limit(Some(64), 128), Some(64));
        assert_eq!(effective_bitrate_limit(Some(256), 128), Some(256));
        assert_eq!(effective_bitrate_limit(Some(0), 128), None);
    }
    #[test]
    fn bitrate_limit_above_the_ceiling_is_rejected() {
        let mut config = configured();
        config.mounts[0].max_bitrate_kbps = Some(MAX_BITRATE_KBPS_CEILING);
        config.sources.max_bitrate_kbps = MAX_BITRATE_KBPS_CEILING;
        assert!(config.validate().is_ok());
        config.mounts[0].max_bitrate_kbps = Some(MAX_BITRATE_KBPS_CEILING + 1);
        assert!(config.validate().is_err());
        config.mounts[0].max_bitrate_kbps = None;
        config.sources.max_bitrate_kbps = MAX_BITRATE_KBPS_CEILING + 1;
        assert!(config.validate().is_err());
    }
    #[test]
    fn silence_follows_the_global_switch_and_each_mount_may_override_it() -> Result<(), Error> {
        fn parse(text: &str) -> Result<Config, Error> {
            toml::from_str(text).map_err(|_| Error::Configuration("test config does not parse"))
        }
        const MOUNTS: &str = r#"
[[mounts]]
path = "/a"
secret = "0123456789abcdef"
[[mounts]]
path = "/b"
silence = false
secret = "0123456789abcdef"
[[mounts]]
path = "/c"
silence_format = "mp3"
secret = "0123456789abcdef"
"#;
        let off = parse(MOUNTS)?;
        off.validate()?;
        assert!(
            off.mounts
                .iter()
                .all(|m| matches!(off.silence.for_mount(m), Ok(None)))
        );
        let on = parse(&format!(
            "[silence]\nenabled = true\nformat = \"aac\"\nsample_rate = 48000\nchannels = 1\n{MOUNTS}"
        ))?;
        on.validate()?;
        let formats: Vec<_> = on
            .mounts
            .iter()
            .map(|m| {
                on.silence
                    .for_mount(m)
                    .map(|f| f.map(|f| (f.format.media, f.format.rate, f.format.channels)))
            })
            .collect::<Result<_, _>>()?;
        assert_eq!(
            formats,
            [
                Some((crate::media::Media::Aac, 48000, 1)),
                None,
                Some((crate::media::Media::Mp3, 48000, 1)),
            ]
        );
        // A mount can turn silence on by itself.
        let single =
            parse("[[mounts]]\npath = \"/a\"\nsilence = true\nsecret = \"0123456789abcdef\"\n")?;
        single.validate()?;
        assert!(single.silence.for_mount(&single.mounts[0])?.is_some());
        for bad in [
            "[silence]\nenabled = true\nformat = \"ogg\"\n",
            "[silence]\nenabled = true\nsample_rate = 12345\n",
            "[silence]\nenabled = true\nchannels = 6\n",
            "[silence]\nenabled = true\nformat = \"mp3\"\nsample_rate = 96000\n",
        ] {
            assert!(
                parse(&format!("{bad}{MOUNTS}"))?.validate().is_err(),
                "{bad}"
            );
        }
        // Settings that are off are not checked.
        parse(&format!("[silence]\nformat = \"ogg\"\n{MOUNTS}"))?.validate()?;
        Ok(())
    }
    #[test]
    fn a_silence_file_turns_silence_on_and_must_be_valid_audio() -> Result<(), Error> {
        let dir = std::env::temp_dir().join(format!("quikcast-silence-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let mut generator = crate::silence::Generator::new(crate::silence::Format {
            media: crate::media::Media::Mp3,
            rate: 44100,
            channels: 2,
        })?;
        let mut audio = Vec::new();
        for _ in 0..60 {
            generator.frame(&mut audio);
        }
        let good = dir.join("brb.mp3");
        std::fs::write(&good, audio)?;
        let bad = dir.join("notes.txt");
        std::fs::write(&bad, b"not audio at all")?;
        let parse = |text: String| -> Result<Config, Error> {
            toml::from_str(&text).map_err(|_| Error::Configuration("test config does not parse"))
        };
        let mount = |extra: &str| {
            format!("[[mounts]]\npath = \"/a\"\nsecret = \"0123456789abcdef\"\n{extra}\n")
        };
        // The file alone turns silence on for that mount.
        let config = parse(mount(&format!(
            "silence_file = {:?}",
            good.display().to_string()
        )))?;
        config.validate()?;
        assert!(
            config
                .silence
                .for_mount(&config.mounts[0])?
                .is_some_and(|setting| setting.track.is_some())
        );
        // Unless the mount says no.
        let config = parse(mount(&format!(
            "silence = false\nsilence_file = {:?}",
            good.display().to_string()
        )))?;
        assert!(config.silence.for_mount(&config.mounts[0])?.is_none());
        // A global file reaches every mount that has silence on.
        let config = parse(format!(
            "[silence]\nenabled = true\nfile = {:?}\n{}",
            good.display().to_string(),
            mount("")
        ))?;
        config.validate()?;
        assert!(
            config
                .silence
                .for_mount(&config.mounts[0])?
                .is_some_and(|setting| setting.track.is_some())
        );
        for broken in [
            bad.display().to_string(),
            dir.join("missing.mp3").display().to_string(),
        ] {
            let config = parse(mount(&format!("silence_file = {broken:?}")))?;
            assert!(config.validate().is_err(), "{broken}");
        }
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
    #[test]
    fn flac_limits_reject_zero_oversize_and_budget_shortfalls() -> Result<(), Error> {
        let mut config = Config::default();
        config.mounts.push(MountConfig {
            path: "/flac".into(),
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
        config.validate()?;
        for limit in [0, 41, 256 * 1024 + 1, usize::MAX] {
            config.limits.flac_initialization_bytes = limit;
            assert!(config.validate().is_err());
        }
        config.limits.flac_initialization_bytes = 65536;
        for limit in [0, 15, 4 * 1024 * 1024 + 1, usize::MAX] {
            config.limits.flac_frame_bytes = limit;
            assert!(config.validate().is_err());
        }
        config.limits.flac_frame_bytes = 1024 * 1024;
        config.limits.retained_audio_budget = 1;
        assert!(config.validate().is_err());
        Ok(())
    }
    #[test]
    fn singular_table_names_are_accepted_as_aliases() -> Result<(), Error> {
        let singular: Config = toml::from_str(
            "[[mount]]\npath='/a'\nsecret='0123456789abcdef'\n[mount.access]\nip_deny=['192.0.2.1']\n[[relay]]\nmount='/a'\nurl='https://origin.example/live'",
        )?;
        let plural: Config = toml::from_str(
            "[[mounts]]\npath='/a'\nsecret='0123456789abcdef'\n[mounts.access]\nip_deny=['192.0.2.1']\n[[relays]]\nmount='/a'\nurl='https://origin.example/live'",
        )?;
        assert_eq!(singular.mounts.len(), 1);
        assert_eq!(singular.relays.len(), 1);
        assert_eq!(singular.mounts[0].path, plural.mounts[0].path);
        singular.validate()?;
        // Mixing both spellings of the same list is ambiguous and refused.
        assert!(
            toml::from_str::<Config>(
                "[[mount]]\npath='/a'\nsecret='0123456789abcdef'\n[[mounts]]\npath='/b'\nsecret='0123456789abcdef'"
            )
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn mount_station_keys_are_validated_like_the_defaults() -> Result<(), Error> {
        let parse = |line: &str| {
            toml::from_str::<Config>(&format!(
                "[[mounts]]\npath='/a'\nsecret='mount-secret-0123456789'\n{line}\n"
            ))
            .map_err(|e| Error::caused("test config", e))
        };
        parse("description='Today’s café mix'\ngenre=''")?.validate()?;
        for field in ["description", "genre"] {
            for value in [
                r#""two\nlines""#.to_owned(),
                format!("'{}'", "x".repeat(8193)),
            ] {
                let error = parse(&format!("{field} = {value}"))?
                    .validate()
                    .err()
                    .ok_or(Error::StateUnavailable)?;
                let text = format!("{error:?} {error}");
                assert!(text.contains("mounts[0]"), "{text}");
            }
            let error = parse(&format!(r#"{field} = "two\nlines""#))?
                .validate()
                .err()
                .ok_or(Error::StateUnavailable)?;
            assert!(error.to_string().contains(&format!("mounts[0].{field}")));
        }
        Ok(())
    }
    #[test]
    fn custom_headers_parse_and_refuse_unsafe_entries() -> Result<(), Error> {
        let config: Config = toml::from_str(
            "[headers]\n\"Access-Control-Allow-Origin\" = '*'\n[[mounts]]\npath='/a'\nsecret='0123456789abcdef'\n[mounts.headers]\nX-Robots-Tag = 'noindex'",
        )?;
        config.validate()?;
        assert_eq!(config.headers["Access-Control-Allow-Origin"], "*");
        assert_eq!(config.mounts[0].headers["X-Robots-Tag"], "noindex");
        let check = |entries: &[(&str, &str)]| {
            let table = entries
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            custom_headers(&table, "headers")
        };
        assert_eq!(check(&[("X-Empty", "")])?.len(), 1);
        for bad in [
            &[("Content-Type", "text/html")][..],
            &[("transfer-encoding", "chunked")],
            &[("Set-Cookie", "a=b")],
            &[("Server", "Icecast 2.4.4")],
            &[("bad name", "x")],
            &[("X-Split", "a\r\nInjected: yes")],
            &[("X-Unicode", "caf\u{e9}")],
            &[("X-Dup", "1"), ("x-dup", "2")],
        ] {
            assert!(check(bad).is_err(), "{bad:?}");
        }
        let long = "v".repeat(MAX_CUSTOM_HEADER_VALUE + 1);
        assert!(check(&[("X-Long", &long)]).is_err());
        let many: BTreeMap<_, _> = (0..=MAX_CUSTOM_HEADERS)
            .map(|i| (format!("X-{i}"), String::new()))
            .collect();
        assert!(custom_headers(&many, "headers").is_err());
        let mut config = configured();
        config.mounts[0]
            .headers
            .insert("Connection".into(), "keep-alive".into());
        assert!(
            config
                .validate()
                .is_err_and(|e| e.to_string().contains("mounts[0].headers"))
        );
        Ok(())
    }
    #[test]
    fn console_is_an_alias_of_ui() -> Result<(), Error> {
        let ui: Config = toml::from_str("[ui]\nenabled=true\nmode='public'")?;
        let console: Config = toml::from_str("[console]\nenabled=true\nmode='public'")?;
        assert!(console.ui.enabled);
        assert!(console.ui.mode == ui.ui.mode);
        // Spelling the same table both ways is ambiguous and refused.
        assert!(toml::from_str::<Config>("[ui]\nenabled=true\n[console]\nenabled=true").is_err());
        Ok(())
    }
    #[test]
    fn max_mounts_caps_static_mounts_and_is_bounded() -> Result<(), Error> {
        let mut config = configured();
        let template = |i: usize| MountConfig {
            path: format!("/m{i}"),
            fallback: None,
            username: "source".into(),
            secret: Some("0123456789abcdef-secret".into()),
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
        };
        config.mounts = (0..65).map(template).collect();
        // The default of 64 still refuses a 65th mount, naming the setting to raise.
        assert!(
            config
                .validate()
                .is_err_and(|e| e.to_string().contains("limits.max_mounts")),
            "65 mounts exceed the default cap"
        );
        // Raising the cap (and the memory budget it needs) admits them.
        config.limits.max_mounts = 128;
        config.limits.retained_audio_budget = 8 * 1024 * 1024 * 1024;
        config.validate()?;
        // The setting itself is bounded.
        config.limits.max_mounts = 0;
        assert!(config.validate().is_err());
        config.limits.max_mounts = MAX_MOUNTS_CEILING + 1;
        assert!(config.validate().is_err());
        Ok(())
    }
    #[test]
    fn validates_native_mount_limits_secrets_and_reserved_routes() -> Result<(), Error> {
        let mut config = configured();
        config.mounts[0].listener_limit = Some(0);
        config.validate()?;
        config.mounts[0].listener_limit = Some(config.limits.max_listeners + 1);
        assert!(config.validate().is_err());
        config.mounts[0].listener_limit = None;
        config.mounts[0].path = "/api/server".into();
        assert!(config.validate().is_err());
        config.mounts[0].path = "/radio.mp3".into();
        config.mounts.push(MountConfig {
            path: "/radio.mp3".into(),
            fallback: None,
            username: "source".into(),
            secret: Some("different-secret-0123456789".into()),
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
        assert!(config.validate().is_err());
        config.mounts.pop();
        config.trusted_proxies.ips.push("192.0.2.0/33".into());
        assert!(config.validate().is_err());
        for token in ["short", "space-containing-token-0123456789 abcd"] {
            assert!(
                ManagementConfig {
                    token: Some(token.into()),
                    token_file: None,
                    ..Default::default()
                }
                .credential()
                .is_err()
            );
        }
        assert!(
            ManagementConfig {
                token: None,
                token_file: None,
                ..Default::default()
            }
            .credential()
            .is_err()
        );
        assert!(
            ManagementConfig {
                token: Some("0123456789abcdef0123456789abcdef".into()),
                token_file: Some("unused".into()),
                ..Default::default()
            }
            .credential()
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn bounds_the_connection_limit() -> Result<(), Error> {
        let mut config = configured();
        config.limits.max_connections = MAX_CONNECTIONS_CEILING;
        config.validate()?;
        // Listeners up to the ceiling fit once the memory budget covers them.
        config.limits.max_listeners = MAX_CONNECTIONS_CEILING;
        assert!(
            config
                .validate()
                .is_err_and(|e| { e.to_string().contains("limits.retained_audio_budget") })
        );
        config.limits.retained_audio_budget = 64 * 1024 * 1024 * 1024;
        config.validate()?;
        for invalid in [0, MAX_CONNECTIONS_CEILING + 1] {
            config.limits.max_connections = invalid;
            assert!(
                config
                    .validate()
                    .is_err_and(|e| { e.to_string().contains("limits.max_connections") })
            );
        }
        Ok(())
    }
    #[test]
    fn rejects_impossible_budgets_and_overflow_before_binding() -> Result<(), Error> {
        let mut config = configured();
        config.validate()?;
        config.limits.retained_audio_budget = 1;
        assert!(config.validate().is_err());
        config.limits.retained_audio_budget = usize::MAX;
        config.limits.ring_bytes = usize::MAX;
        assert!(config.validate().is_err());
        Ok(())
    }
    #[test]
    fn remote_admin_requires_switch_strong_token_and_consistent_options() {
        let token = "0123456789abcdef0123456789abcdef";
        let remote = |token: Option<&str>| ManagementConfig {
            token: token.map(Into::into),
            allow_remote: true,
            ..Default::default()
        };
        let mut config = configured();
        config.admin_listen = ([0, 0, 0, 0], 9090).into();
        config.management = Some(ManagementConfig {
            token: Some(token.into()),
            ..Default::default()
        });
        let message = config.validate().err().map(|e| e.to_string());
        assert!(message.is_some_and(|m| m.contains("allow_remote")));
        config.management = Some(remote(Some("short")));
        assert!(config.validate().is_err());
        config.management = None;
        assert!(config.validate().is_err());
        config.management = Some(remote(Some(token)));
        assert!(config.validate().is_ok());
        config.admin_listen = ([0; 16], 9090).into();
        assert!(config.validate().is_ok());
        let mut allowed = remote(Some(token));
        allowed.allowed_ips = vec!["192.0.2.0/24".into(), "2001:db8::/32".into()];
        config.management = Some(allowed);
        assert!(config.validate().is_ok());
        let mut bad = remote(Some(token));
        bad.allowed_ips = vec!["192.0.2.0/33".into()];
        config.management = Some(bad);
        assert!(config.validate().is_err());
        let mut exempt = remote(Some(token));
        exempt.throttle_exempt_ips = vec![
            "192.0.2.1".into(),
            "192.0.2.0/24".into(),
            "2001:db8::/32".into(),
            "::ffff:198.51.100.0/120".into(),
        ];
        config.management = Some(exempt);
        assert!(config.validate().is_ok());
        for entries in [
            vec!["localhost".to_owned()],
            vec![String::new()],
            vec!["192.0.2.1".to_owned(); 65],
        ] {
            let mut bad = remote(Some(token));
            bad.throttle_exempt_ips = entries;
            config.management = Some(bad);
            let message = config.validate().err().map(|e| e.to_string());
            assert!(message.is_some_and(|m| m.contains("management.throttle_exempt_ips")));
        }
        let mut tls = remote(Some(token));
        tls.tls = true;
        config.management = Some(tls);
        assert!(config.validate().is_err(), "tls needs a [tls] section");
        // Remote-only options without the switch are mistakes, not silent no-ops.
        config.admin_listen = ([127, 0, 0, 1], 9090).into();
        for management in [
            ManagementConfig {
                token: Some(token.into()),
                allowed_ips: vec!["192.0.2.1".into()],
                ..Default::default()
            },
            ManagementConfig {
                token: Some(token.into()),
                throttle_exempt_ips: vec!["192.0.2.1".into()],
                ..Default::default()
            },
            ManagementConfig {
                token: Some(token.into()),
                tls: true,
                ..Default::default()
            },
        ] {
            config.management = Some(management);
            assert!(config.validate().is_err());
        }
        assert!(
            toml::from_str::<Config>(
                "[management]\ntoken='0123456789abcdef0123456789abcdef'\nallow_remote=true\nallowed_ips=['10.0.0.0/8']\ntls=false"
            )
            .is_ok()
        );
    }
    #[test]
    fn rejects_public_admin_binding_and_noncanonical_mounts() {
        let mut config = configured();
        config.admin_listen = ([0, 0, 0, 0], 9090).into();
        assert!(config.validate().is_err());
        config.admin_listen = ([127, 0, 0, 1], 9090).into();
        for path in ["/admin/x", "/radio%2emp3", "/../radio.mp3"] {
            config.mounts[0].path = path.into();
            assert!(config.validate().is_err());
        }
        assert!(toml::from_str::<Config>("unexpected = 1").is_err());
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ManagementConfig {
    pub token: Option<String>,
    pub token_file: Option<std::path::PathBuf>,
    /// Permit `admin_listen` to bind a non-loopback address. Needs a restart to change.
    pub allow_remote: bool,
    /// Optional peer IP/CIDR allow-list for the admin listener (only with `allow_remote`).
    pub allowed_ips: Vec<String>,
    /// Client IPs/CIDRs exempt from the failed-authentication limit (only with
    /// `allow_remote`). They must still authenticate.
    pub throttle_exempt_ips: Vec<String>,
    /// Serve the admin listener over TLS using the top-level `[tls]` certificate
    /// (only with `allow_remote`).
    pub tls: bool,
}
impl ManagementConfig {
    pub(crate) fn validate(&self, tls_configured: bool) -> Result<(), Error> {
        if !self.allow_remote {
            for (set, field) in [
                (!self.allowed_ips.is_empty(), "management.allowed_ips"),
                (
                    !self.throttle_exempt_ips.is_empty(),
                    "management.throttle_exempt_ips",
                ),
                (self.tls, "management.tls"),
            ] {
                if set {
                    return Err(Error::validation(
                        field,
                        "requires management.allow_remote = true",
                    ));
                }
            }
            return Ok(());
        }
        self.credential().map_err(|e| {
            e.context("management (allow_remote requires a token of 32..512 bytes)")
        })?;
        if self.tls && !tls_configured {
            return Err(Error::validation(
                "management.tls",
                "requires a top-level [tls] certificate and key",
            ));
        }
        self.allowed_networks()?;
        self.throttle_exempt_networks().map(|_| ())
    }
    pub(crate) fn allowed_networks(&self) -> Result<Vec<crate::client::Network>, Error> {
        Self::networks(&self.allowed_ips, "management.allowed_ips")
    }
    pub(crate) fn throttle_exempt_networks(&self) -> Result<Vec<crate::client::Network>, Error> {
        Self::networks(&self.throttle_exempt_ips, "management.throttle_exempt_ips")
    }
    fn networks(values: &[String], field: &str) -> Result<Vec<crate::client::Network>, Error> {
        if values.len() > 64 {
            return Err(Error::validation(field, "maximum 64 entries"));
        }
        values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                crate::client::Network::parse(value).map_err(|e| {
                    e.context(format!(
                        "{field}[{index}]: invalid IP address or CIDR {value:?}"
                    ))
                })
            })
            .collect()
    }
    pub(crate) fn credential(&self) -> Result<crate::auth::Bearer, Error> {
        let bytes = match (&self.token, &self.token_file) {
            (Some(token), None) => token.as_bytes().to_vec(),
            (None, Some(path)) => crate::secrets::read(path, "token_file", 512)?,
            _ => {
                return Err(Error::Configuration(
                    "specify exactly one management token or token_file",
                ));
            }
        };
        crate::auth::Bearer::new(&bytes).map_err(|e| {
            e.context(match &self.token_file {
                Some(path) => format!("token_file: {}", path.display()),
                None => "token".into(),
            })
        })
    }
}

/// Icecast-compatible admin API (`/admin/stats`, `/admin/listclients`,
/// `/admin/killclient`, `/admin/listmounts`) on the streaming listener, so panels such
/// as Icecast control panels can use Quikcast as a remote Icecast server. Off unless this section exists.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IcecastAdminConfig {
    pub username: String,
    pub password: Option<String>,
    pub password_file: Option<std::path::PathBuf>,
}
impl Default for IcecastAdminConfig {
    fn default() -> Self {
        Self {
            username: "admin".into(),
            password: None,
            password_file: None,
        }
    }
}
impl IcecastAdminConfig {
    pub(crate) fn credential(&self) -> Result<crate::auth::Credential, Error> {
        let bytes = match (&self.password, &self.password_file) {
            (Some(password), None) => password.as_bytes().to_vec(),
            (None, Some(path)) => crate::secrets::read(path, "password_file", 512)?,
            _ => {
                return Err(Error::Configuration(
                    "icecast_admin: specify exactly one of password or password_file",
                ));
            }
        };
        crate::auth::Credential::new(&self.username, &bytes)
            .map_err(|e| e.context("icecast_admin (password must be 16..512 bytes)"))
    }
}

/// Embedded console configuration; credentials are never serialized.
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub enabled: bool,
    pub mode: UiMode,
    pub username: String,
    pub password_file: Option<std::path::PathBuf>,
    pub secure_cookie: bool,
    /// Seconds a console sign-in stays valid, measured from login.
    pub session_duration: u64,
    /// Mounts the public status page may disclose: a list of configured mount paths, or
    /// `["*"]` for every mount including encoder-created ones. When omitted, a mode with a
    /// public page shows every mount and `private` shows none.
    pub public_mounts: Option<Vec<String>>,
    /// Externally visible address of the streaming listener (for example
    /// `https://radio.example.com`), used for the console's copy and play links.
    pub public_url: Option<String>,
    /// Keep every listener count, and the server-wide total, off public status output.
    /// Applies to `/status-json.xsl` even when the console is disabled.
    pub hide_listener_count: bool,
}
/// What the embedded UI serves.
///
/// `private` is the sign-in console at `/console`; `public` is the sanitized
/// status page at `/`; `both` runs the two side by side.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiMode {
    Private,
    Public,
    Both,
}
impl UiMode {
    pub fn has_console(self) -> bool {
        matches!(self, Self::Private | Self::Both)
    }
    pub fn has_public_page(self) -> bool {
        matches!(self, Self::Public | Self::Both)
    }
}
impl Default for UiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: UiMode::Private,
            username: String::new(),
            password_file: None,
            secure_cookie: true,
            session_duration: 3600,
            public_mounts: None,
            public_url: None,
            hide_listener_count: false,
        }
    }
}

impl Limits {
    pub(crate) fn dynamic_capacity(&self, static_mounts: usize) -> Result<usize, Error> {
        let l = self;
        // Reserve all ring slots plus ingress/metadata and listener-held frames before admission.
        let generation = l
            .ring_entries
            .checked_mul(crate::ring::entry_size())
            .and_then(|v| v.checked_add(l.ring_bytes))
            .and_then(|v| {
                v.checked_add(
                    CHUNK_BYTES
                        + 8192
                        + crate::icy::MAX_BLOCK
                        + crate::media::MAX_PAGE
                        + 2 * crate::media::MAX_HEADERS
                        + l.flac_initialization_bytes
                        + l.flac_frame_bytes
                        + crate::media::flac::HEADER_LOOKAHEAD
                        + 2048,
                )
            });
        let required = generation
            .and_then(|v| v.checked_mul(2 * static_mounts))
            .and_then(|v| {
                l.max_listeners
                    .checked_mul(
                        2 * CHUNK_BYTES
                            + crate::icy::MAX_BLOCK
                            + crate::media::MAX_HEADERS.max(l.flac_initialization_bytes)
                            + 4096
                            // Requested identity is retained alongside the serving path.
                            + 2048,
                    )
                    .and_then(|listeners| v.checked_add(listeners))
            });
        let generation = generation.ok_or(Error::Configuration("audio reservation overflow"))?;
        let required = required.ok_or(Error::Configuration("audio reservation overflow"))?;
        let remaining = l.retained_audio_budget.checked_sub(required).ok_or_else(|| {
            Error::validation(
                "limits.retained_audio_budget",
                format!(
                    "retained audio budget cannot cover admission reservations: {static_mounts} mount(s) and max_listeners = {} need about {} MiB but retained_audio_budget is {} MiB; lower limits.max_listeners or raise limits.retained_audio_budget",
                    l.max_listeners,
                    required.div_ceil(1024 * 1024),
                    l.retained_audio_budget / (1024 * 1024),
                ),
            )
        })?;
        Ok((remaining / generation / 2).min(l.max_connections))
    }
}

#[cfg(test)]
mod default_limit_tests {
    use super::*;

    /// A first-time operator adding mounts must not hit the memory-budget check
    /// before touching any limit: the default budget covers every allowed mount.
    #[test]
    fn default_limits_hold_the_maximum_number_of_static_mounts() -> Result<(), Error> {
        let limits = Limits::default();
        for mounts in [1, 2, 3, 8, limits.max_mounts] {
            limits.dynamic_capacity(mounts)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod sources_tests {
    use super::*;
    use crate::server::Server;
    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const STATIC: &str = "[[mounts]]\npath='/static'\nsecret='static-secret-0123456789'\n";
    #[test]
    fn omitted_disabled_enabled_inheritance_and_defaults() -> TestResult {
        for sources in [
            "",
            "[sources]\nallow_dynamic_mounts=false\n",
            "[sources]\nallow_dynamic_mounts=true\nsecret='global-secret-0123456789'\n",
            "[sources]\nusername='encoder'\nsecret='global-secret-0123456789'\n[sources.defaults]\nname='Radio'\n",
            "[sources]\nsecret='global-secret-0123456789'\n[sources.defaults]\nname='Radio'\ndescription=''\ngenre='Dance'\nurl='https://example.com'\npublic=false\n",
        ] {
            let mut c: Config = toml::from_str(&format!("{sources}{STATIC}"))?;
            c.limits.max_connections = 64;
            c.limits.max_handshakes = 16;
            c.limits.max_listeners = 32;
            c.limits.listeners_per_mount = 32;
            Server::new(c)?;
        }
        Server::new(toml::from_str(
            "[sources]\nallow_dynamic_mounts=true\nusername='source'\nsecret='global-secret-0123456789'",
        )?)?;
        Server::new(toml::from_str(
            "[sources]\nsecret='global-secret-0123456789'\n[[mounts]]\npath='/inherited'",
        )?)?;
        assert!(Server::new(toml::from_str("[[mounts]]\npath='/missing'")?).is_err());
        Ok(())
    }
    #[test]
    fn invalid_global_credentials_and_policy_in_defaults_reject() -> TestResult {
        for extra in [
            "allow_dynamic_mounts=true",
            "secret='short'",
            "username=''\nsecret='global-secret-0123456789'",
            "username='bad:user'\nsecret='global-secret-0123456789'",
            "username='only'",
            "secret='global-secret-0123456789'\nsecret_file='missing'",
            "secret_file='/nonexistent/quikcast-source-secret'",
            "[sources.defaults]\nname=\"bad\\nheader\"",
            "[sources.defaults]\nname='", /* invalid TOML too */
        ] {
            let config = toml::from_str::<Config>(&format!("[sources]\n{extra}\n{STATIC}"));
            assert!(config.is_err() || config.is_ok_and(|c| Server::new(c).is_err()));
        }
        for policy in [
            "listener_limit=1",
            "source_access={}",
            "ring_bytes=1",
            "fallback='/x'",
            "hls={}",
        ] {
            assert!(
                toml::from_str::<Config>(&format!("[sources.defaults]\n{policy}\n{STATIC}"))
                    .is_err()
            );
        }
        assert!(
            Server::new(toml::from_str(&format!(
                "[sources.defaults]\nname='{}'\n{STATIC}",
                "x".repeat(8193)
            ))?)
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn global_source_secret_remains_separate_from_hls_scope() -> TestResult {
        let c: Config = toml::from_str(
            "[sources]\nallow_dynamic_mounts=true\nsecret='shared-secret-0123456789'\n[hls]\nsecret='shared-secret-0123456789'",
        )?;
        assert!(Server::new(c).is_err());
        Ok(())
    }
    #[test]
    fn global_secret_file_relative_resolution_and_shared_loading_rules() -> TestResult {
        let mut random = [0; 8];
        getrandom::fill(&mut random)?;
        let path =
            std::env::temp_dir().join(format!("quikcast-global-{}", u64::from_le_bytes(random)));
        std::fs::create_dir(&path)?;
        let result = (|| -> TestResult {
            std::fs::write(path.join("source"), "global-secret-0123456789\r\n")?;
            std::fs::write(
                path.join("config"),
                "[sources]\nallow_dynamic_mounts=true\nusername='source'\nsecret_file='source'",
            )?;
            let c = Config::load(&path.join("config"))?;
            assert_eq!(
                c.sources.secret_file.as_deref(),
                Some(path.join("source").as_path())
            );
            Server::new(c)?;
            std::fs::write(path.join("source"), "")?;
            assert!(Server::new(Config::load(&path.join("config"))?).is_err());
            std::fs::remove_file(path.join("source"))?;
            assert!(Server::new(Config::load(&path.join("config"))?).is_err());
            Ok(())
        })();
        std::fs::remove_dir_all(path)?;
        result
    }
}
