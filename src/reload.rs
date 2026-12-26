//! One immutable admission snapshot. Preparation performs all I/O off the async workers;
//! publication is a single pointer swap and never changes existing media generations.
use crate::{
    access::{Access, Policy},
    auth::{Bearer, Credential},
    config::{Config, Limits, MountConfig},
    error::Error,
    fallback::Routes,
    mounts::Mount,
    relay::Relay,
    server::Runtime,
    source_access::SourcePolicy,
    trusted_proxies::TrustedProxies,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};

pub(crate) struct MountSettings {
    pub credential: Arc<Credential>,
    pub listener_auth: crate::listener_auth::Policy,
    pub access: Policy,
    pub source_access: SourcePolicy,
    pub charset: Option<&'static encoding_rs::Encoding>,
    pub max_listener_duration: Option<std::time::Duration>,
    pub intro: Option<Arc<crate::intro::Intro>>,
    /// The silence that keeps listeners connected while the mount has no source; `None` is off.
    pub silence: Option<crate::silence::Setting>,
    /// Fixed for the life of a mount: changing it needs a restart.
    pub listener_limit: Option<usize>,
    /// Keep the listener count off the public status page.
    pub hide_listener_count: bool,
    /// Highest source bitrate in kbit/s, already resolved against the global default; `None`
    /// is unlimited.
    pub max_bitrate_kbps: Option<u32>,
    /// Custom response headers for this mount's listeners, over the global ones.
    pub headers: http::HeaderMap,
    /// `[sources.defaults]` overlaid with this mount's own station keys.
    pub station_defaults: http::HeaderMap,
}
impl Snapshot {
    /// Hand each configured mount the silence setting it was published with.
    pub(crate) fn apply_silence(&self) {
        for (path, mount) in self.static_mounts.iter() {
            mount.set_silence(
                self.mounts
                    .get(path)
                    .and_then(|settings| settings.silence.clone()),
            );
        }
    }
}
pub(crate) struct Snapshot {
    pub generation: u64,
    pub committed_at: u64,
    pub mounts: HashMap<String, MountSettings>,
    /// The configured mounts, published together with the settings that describe them.
    pub static_mounts: Arc<HashMap<String, Arc<Mount>>>,
    pub source_credential: Option<Arc<Credential>>,
    pub allow_dynamic_mounts: bool,
    /// Bitrate limit for dynamic mounts; `None` is unlimited.
    pub default_max_bitrate_kbps: Option<u32>,
    pub source_defaults: http::HeaderMap,
    /// Custom headers for every response on the public listener.
    pub headers: http::HeaderMap,
    pub routes: Routes,
    pub access: Access,
    /// The compiled rules file, when `[access] rules_file` is set.
    pub rules: Option<Arc<crate::rules::Program>>,
    pub trusted_proxies: TrustedProxies,
    pub tls: Option<tokio_rustls::TlsAcceptor>,
    pub management: Option<Bearer>,
    /// Icecast-compatible `/admin/*` credential on the streaming listener.
    pub icecast_admin: Option<Credential>,
    /// Remote administration policy; `None` keeps the loopback-only behaviour.
    pub management_remote: Option<RemoteAdmin>,
    pub ui: Option<Arc<crate::ui::Console>>,
    /// `[ui] hide_listener_count`: every mount, including encoder-created ones.
    pub hide_listener_count: bool,
    pub hls_credential: Option<Arc<Credential>>,
    pub hls_listener_auth: BTreeMap<String, crate::listener_auth::Policy>,
    pub hls_cors: Option<http::HeaderValue>,
    pub relays: BTreeMap<String, Arc<Relay>>,
    pub relay_transport: Option<Arc<crate::relay::transport::Transport>>,
    pub primary: Option<crate::replica::PrimaryService>,
    pub replica: Option<crate::replica::ReplicaService>,
}
impl Snapshot {
    /// Whether public status output leaves out this mount's listener count.
    pub(crate) fn hides_listener_count(&self, path: &str) -> bool {
        self.hide_listener_count || self.mounts.get(path).is_some_and(|m| m.hide_listener_count)
    }
    /// The server-wide total would reveal any hidden count, so one is enough to drop it.
    pub(crate) fn hides_listener_total(&self) -> bool {
        self.hide_listener_count || self.mounts.values().any(|m| m.hide_listener_count)
    }
}

/// Reloadable policy of an admin listener that `allow_remote` exposed.
pub(crate) struct RemoteAdmin {
    pub allowed: Vec<crate::client::Network>,
    throttle_exempt: Vec<crate::client::Network>,
    pub tls: bool,
}
impl RemoteAdmin {
    /// Whether the failed-authentication limit skips this client. `ip` is the address
    /// the limiter keys on. A trusted proxy's own address, resolved because its
    /// `X-Forwarded-For` was unusable, never qualifies: the client controls that header.
    pub(crate) fn throttle_exempt(
        &self,
        connection: &crate::client::ConnectionInfo,
        ip: std::net::IpAddr,
    ) -> bool {
        let ip = crate::client::canonical_ip(ip);
        !connection.forwarding_rejected
            && self
                .throttle_exempt
                .iter()
                .any(|network| network.contains(ip))
    }
}

/// No secrets are retained in the restart comparison. Every top-level/mount field
/// is destructured deliberately so new fields require a classification here.
#[derive(PartialEq, Eq)]
pub(crate) struct StaticConfig {
    listen: std::net::SocketAddr,
    admin_listen: std::net::SocketAddr,
    log_filter: String,
    limits: Limits,
    tls_enabled: bool,
    management_remote: bool,
}
impl StaticConfig {
    pub(crate) fn new(config: &Config) -> Self {
        let Config {
            listen,
            admin_listen,
            log_filter,
            limits,
            mounts: _,
            sources: _,
            relays: _,
            primary: _,
            replica: _,
            hls: _,
            management,
            icecast_admin: _,
            ui: _,
            trusted_proxies: _,
            tls,
            access: _,
            headers: _,
            silence: _,
        } = config;
        Self {
            listen: *listen,
            admin_listen: *admin_listen,
            log_filter: log_filter.clone(),
            limits: limits.clone(),
            tls_enabled: tls.is_some(),
            management_remote: management.as_ref().is_some_and(|m| m.allow_remote),
        }
    }
    pub(crate) fn log_filter(&self) -> &str {
        &self.log_filter
    }
    pub(crate) fn listen_port(&self) -> u16 {
        self.listen.port()
    }
    fn check(&self, candidate: &Self) -> Result<(), Error> {
        for (changed, field) in [
            (self.listen != candidate.listen, "listen"),
            (self.admin_listen != candidate.admin_listen, "admin_listen"),
            (
                self.management_remote != candidate.management_remote,
                "management.allow_remote",
            ),
            (self.log_filter != candidate.log_filter, "log_filter"),
            (self.limits != candidate.limits, "limits"),
            (
                self.tls_enabled != candidate.tls_enabled,
                "tls enablement (certificates themselves reload)",
            ),
        ] {
            if changed {
                return Err(Error::RestartRequired(field));
            }
        }
        Ok(())
    }
}
impl Snapshot {
    /// Add the configured custom headers to a public-listener response: the global ones,
    /// then, for a listener request to a configured mount, that mount's own.
    pub(crate) fn apply_headers(
        &self,
        method: &http::Method,
        path: &str,
        response: &mut http::HeaderMap,
    ) {
        crate::config::apply_headers(&self.headers, response);
        if matches!(*method, http::Method::GET | http::Method::HEAD)
            && let Some(mount) = self.mounts.get(path)
        {
            crate::config::apply_headers(&mount.headers, response);
        }
    }
    pub(crate) fn prepare(
        config: &Config,
        mounts: &HashMap<String, Arc<Mount>>,
        old: Option<&Self>,
        baseline: &StaticConfig,
    ) -> Result<Self, Error> {
        config
            .validate()
            .map_err(|e| e.context("configuration validation failed"))?;
        baseline.check(&StaticConfig::new(config))?;
        if let Some(old) = old {
            for mount in &config.mounts {
                if old
                    .mounts
                    .get(&mount.path)
                    .is_some_and(|live| live.listener_limit != mount.listener_limit)
                {
                    return Err(Error::RestartRequired("mounts.listener_limit"));
                }
            }
        }
        let rules = match config.access.as_ref().and_then(|a| a.rules_file.as_ref()) {
            Some(path) => Some(Arc::new(crate::rules::Program::load(
                path,
                config
                    .access
                    .as_ref()
                    .and_then(|a| a.rules_cache_dir.as_deref()),
                old.and_then(|s| s.rules.as_deref()),
            )?)),
            None => None,
        };
        // Always reopen the MMDB, even when its configured path has not changed.
        let access = Access::build_with(config, rules.as_ref().is_some_and(|r| r.needs_asn))?;
        if let Some(rules) = &rules {
            rules.run_tests(&access)?;
        }
        let source_credential = config.sources.credential()?.map(Arc::new);
        let source_defaults = config.sources.defaults.headers()?;
        let settings = config
            .mounts
            .iter()
            .enumerate()
            .map(|(index, m)| {
                Ok((
                    m.path.clone(),
                    MountSettings {
                        credential: if m.secret.is_none() && m.secret_file.is_none() {
                            source_credential
                                .clone()
                                .ok_or(Error::Configuration("missing source credential"))?
                        } else {
                            Arc::new(
                                m.credential()
                                    .map_err(|e| e.context(format!("mounts[{index}]")))?,
                            )
                        },
                        listener_auth: crate::listener_auth::Policy::build(&m.listener_auth)
                            .map_err(|e| e.context(format!("mounts[{index}].listener_auth")))?,
                        access: Policy::build(
                            m.access.as_ref(),
                            &format!("mounts[{index}].access"),
                        )
                        .map_err(|e| e.context(format!("mount {:?}", m.path)))?,
                        source_access: SourcePolicy::build(m.source_access.as_ref(), &m.path)
                            .map_err(|e| e.context(format!("mounts[{index}].source_access")))?,
                        charset: m
                            .charset
                            .as_deref()
                            .map(|label| {
                                crate::charset::lookup(label).ok_or(Error::Configuration(
                                    "mount charset is not a supported character set",
                                ))
                            })
                            .transpose()
                            .map_err(|e| e.context(format!("mounts[{index}].charset")))?,
                        max_listener_duration: (m.max_listener_duration > 0)
                            .then(|| std::time::Duration::from_secs(m.max_listener_duration)),
                        intro: m
                            .intro
                            .as_deref()
                            .map(|path| crate::intro::Intro::load(path).map(Arc::new))
                            .transpose()
                            .map_err(|e| e.context(format!("mounts[{index}].intro")))?,
                        silence: config
                            .silence
                            .for_mount(m)
                            .map_err(|e| e.context(format!("mounts[{index}].silence")))?,
                        listener_limit: m.listener_limit,
                        hide_listener_count: m.hide_listener_count,
                        max_bitrate_kbps: crate::config::effective_bitrate_limit(
                            m.max_bitrate_kbps,
                            config.sources.max_bitrate_kbps,
                        ),
                        headers: crate::config::custom_headers(
                            &m.headers,
                            &format!("mounts[{index}].headers"),
                        )?,
                        station_defaults: {
                            let mut headers = source_defaults.clone();
                            headers.extend(m.station_headers(index)?);
                            headers
                        },
                    },
                ))
            })
            .collect::<Result<HashMap<_, _>, Error>>()?;
        let headers = crate::config::custom_headers(&config.headers, "headers")?;
        let hls_listener_auth = crate::listener_auth::hls_policies(config.hls.as_ref())?;
        let hls_credential = config
            .hls
            .as_ref()
            .map(|h| {
                h.ingest_credential()
                    .map(|c| c.map(Arc::new))
                    .map_err(|e| e.context("adaptive"))
            })
            .transpose()?
            .flatten();
        if let Some(hls) = &hls_credential
            && (settings.values().any(|m| hls.same_secret(&m.credential))
                || source_credential
                    .as_ref()
                    .is_some_and(|s| hls.same_secret(s)))
        {
            return Err(Error::Configuration(
                "adaptive.secret: HLS and source scopes require different machine secrets",
            ));
        }
        let hls_cors = config
            .hls
            .as_ref()
            .and_then(|h| h.cors_origin.as_ref())
            .map(|s| {
                http::HeaderValue::from_str(s)
                    .map_err(|e| Error::caused("hls.cors_origin: invalid header value", e))
            })
            .transpose()?;
        let mut relays = BTreeMap::new();
        for (index, config) in config.relays.iter().enumerate() {
            // Preparing a relay reads its secret and validates local state, never connects.
            let candidate =
                Relay::new(config.clone()).map_err(|e| e.context(format!("relays[{index}]")))?;
            let relay = if let Some(previous) = old.and_then(|s| s.relays.get(&config.mount)) {
                if candidate.same_configuration(previous) {
                    previous.clone()
                } else {
                    candidate.inherit_control(previous)?;
                    Arc::new(candidate)
                }
            } else {
                Arc::new(candidate)
            };
            relays.insert(config.mount.clone(), relay);
        }
        let relay_transport = if relays.is_empty() {
            None
        } else {
            Some(match old.and_then(|s| s.relay_transport.clone()) {
                Some(transport) => transport,
                None => Arc::new(crate::relay::transport::Transport::new()?),
            })
        };
        let ui = crate::ui::Console::prepare(&config.ui, mounts, old.and_then(|s| s.ui.as_ref()))
            .map_err(|e| e.context("ui"))?;
        let primary = config
            .primary
            .as_ref()
            .map(|p| crate::replica::PrimaryService::prepare(p).map_err(|e| e.context("primary")))
            .transpose()?;
        let replica = config
            .replica
            .as_ref()
            .map(|r| crate::replica::ReplicaService::prepare(r).map_err(|e| e.context("replica")))
            .transpose()?;
        Ok(Self {
            ui,
            hide_listener_count: config.ui.hide_listener_count,
            relay_transport,
            primary,
            replica,
            generation: old.map_or(Ok(1), |s| {
                s.generation.checked_add(1).ok_or(Error::SequenceExhausted)
            })?,
            committed_at: crate::management::unix_ms(),
            mounts: settings,
            static_mounts: Arc::new(mounts.clone()),
            source_credential,
            source_defaults,
            headers,
            allow_dynamic_mounts: config.sources.allow_dynamic_mounts,
            default_max_bitrate_kbps: crate::config::effective_bitrate_limit(
                None,
                config.sources.max_bitrate_kbps,
            ),
            routes: Routes::new(&config.mounts, mounts)?,
            access,
            rules,
            trusted_proxies: config.trusted_proxies.prepare()?,
            tls: config.tls.as_ref().map(|t| t.acceptor()).transpose()?,
            icecast_admin: config
                .icecast_admin
                .as_ref()
                .map(|c| c.credential())
                .transpose()?,
            management: config
                .management
                .as_ref()
                .map(|m| m.credential().map_err(|e| e.context("management")))
                .transpose()?,
            management_remote: config
                .management
                .as_ref()
                .filter(|m| m.allow_remote)
                .map(|m| {
                    Ok::<_, Error>(RemoteAdmin {
                        allowed: m.allowed_networks()?,
                        throttle_exempt: m.throttle_exempt_networks()?,
                        tls: m.tls,
                    })
                })
                .transpose()?,
            hls_listener_auth,
            hls_credential,
            hls_cors,
            relays,
        })
    }
}

/// What a reload does to the HLS subsystem. Turning it on or off applies live; its
/// capacities and `directory` are fixed for the life of the process.
pub(crate) enum HlsChange {
    Keep,
    Enable(Box<crate::hls::Hls>),
    Disable,
}
impl HlsChange {
    pub(crate) fn plan(runtime: &crate::server::Runtime, config: &Config) -> Result<Self, Error> {
        match (runtime.hls(), config.hls.as_ref()) {
            (None, None) => Ok(Self::Keep),
            (Some(_), None) => Ok(Self::Disable),
            (None, Some(candidate)) => crate::hls::Hls::new(
                candidate.clone(),
                runtime.metrics.clone(),
                runtime.lifecycle.clone(),
            )
            .map(|hls| Self::Enable(Box::new(hls))),
            (Some(live), Some(candidate)) => {
                if live.config == candidate.fixed_part() {
                    Ok(Self::Keep)
                } else {
                    Err(Error::RestartRequired("hls capacities/budgets/directory"))
                }
            }
        }
    }
}

/// Every configured mount. A path that is already live keeps its `Mount`, so its source and
/// listeners are untouched; a new path gets a fresh one that nothing observes until published.
pub(crate) fn mount_set(
    config: &Config,
    live: Option<&HashMap<String, Arc<Mount>>>,
    metrics: &Arc<crate::metrics::Metrics>,
    lifecycle: &Arc<crate::lifecycle::Lifecycle>,
) -> HashMap<String, Arc<Mount>> {
    config
        .mounts
        .iter()
        .map(|mount| {
            // Every field is named so that a new one must be classified here.
            let MountConfig {
                path,
                listener_limit,
                fallback: _,
                username: _,
                secret: _,
                secret_file: _,
                access: _,
                source_access: _,
                listener_auth: _,
                fallback_when_full: _,
                charset: _,
                max_listener_duration: _,
                hide_listener_count: _,
                max_bitrate_kbps: _,
                intro: _,
                silence: _,
                silence_format: _,
                silence_file: _,
                headers: _,
                description: _,
                genre: _,
            } = mount;
            let mount = live.and_then(|m| m.get(path)).cloned().unwrap_or_else(|| {
                let mut limits = config.limits.clone();
                if let Some(limit) = listener_limit {
                    limits.listeners_per_mount = *limit;
                }
                Arc::new(Mount::new(
                    path.clone(),
                    limits,
                    metrics.clone(),
                    lifecycle.clone(),
                ))
            });
            (path.clone(), mount)
        })
        .collect()
}

pub(crate) struct Source {
    pub path: PathBuf,
    pub log_override: Option<String>,
}
pub(crate) fn load(path: &Path, log_override: Option<&str>) -> Result<Config, Error> {
    let mut config = Config::load(path)?;
    if let Some(filter) = log_override {
        config.log_filter = filter.to_owned();
    }
    Ok(config)
}

/// Clonable reload control for embedders; no HTTP mutation endpoint is installed.
#[derive(Clone)]
pub struct ReloadHandle {
    pub(crate) runtime: Arc<Runtime>,
}
impl ReloadHandle {
    /// Reload the canonical startup file. Calls serialize; the SIGHUP driver also
    /// coalesces bursts so it never creates a queue of preparation tasks.
    pub async fn reload(&self) -> Result<u64, Error> {
        let serial = self
            .runtime
            .reload_preparations
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::StateUnavailable)?;
        let metrics = &self.runtime.metrics;
        crate::observability::add(&metrics.config_reload_attempts, 1);
        let runtime = self.runtime.clone();
        // The blocking worker owns the serialization permit. Cancelling a caller
        // cannot leave an unbounded number of detached preparations running.
        let (prepared, _serial) = match tokio::task::spawn_blocking(move || {
            let prepared = (|| {
                let source = runtime
                    .config_source
                    .as_ref()
                    .ok_or(Error::Configuration("server has no startup config path"))?;
                let mut config = load(&source.path, source.log_override.as_deref())?;
                runtime.replica.apply(&mut config);
                let old = runtime.config.load_full();
                let mounts = mount_set(
                    &config,
                    Some(&old.static_mounts),
                    &runtime.metrics,
                    &runtime.lifecycle,
                );
                let context = |e: Error| {
                    e.context(format!(
                        "failed to prepare configuration {}",
                        source.path.display()
                    ))
                };
                let snapshot =
                    Snapshot::prepare(&config, &mounts, Some(&old), &runtime.static_config)
                        .map_err(context)?;
                let hls = HlsChange::plan(&runtime, &config).map_err(context)?;
                Ok((snapshot, hls))
            })();
            (prepared, serial)
        })
        .await
        {
            Ok((prepared, serial)) => (prepared, Some(serial)),
            Err(error) => (
                Err(Error::caused(
                    "configuration preparation worker failed",
                    error,
                )),
                None,
            ),
        };
        let committed = match prepared {
            Ok((snapshot, hls)) if !self.runtime.shutdown.is_cancelled() => {
                self.commit(snapshot, hls)
            }
            Ok(_) => Err(Error::ShuttingDown),
            Err(error) => Err(error),
        };
        match committed {
            Ok(generation) => {
                self.runtime.config_changed.notify_one();
                crate::observability::add(&metrics.config_reload_successes, 1);
                metrics
                    .config_generation
                    .store(generation, Ordering::Relaxed);
                tracing::info!(generation, "configuration reload committed");
                Ok(generation)
            }
            Err(error) => {
                crate::observability::add(&metrics.config_reload_failures, 1);
                tracing::warn!(reason = %error, "configuration reload rejected; previous configuration remains active");
                Err(error.context(
                    "configuration reload rejected; previous configuration remains active",
                ))
            }
        }
    }
    /// Publish a prepared snapshot. Mounts that left the configuration are closed only after the
    /// swap, so no admission can reach them through the new snapshot.
    fn commit(&self, mut snapshot: Snapshot, hls: HlsChange) -> Result<u64, Error> {
        let runtime = &self.runtime;
        let old = runtime.config.load_full();
        let capacity = runtime
            .limits
            .dynamic_capacity(snapshot.static_mounts.len())?;
        let added: Vec<String> = snapshot
            .static_mounts
            .keys()
            .filter(|path| !old.static_mounts.contains_key(*path))
            .cloned()
            .collect();
        let removed: Vec<Arc<Mount>> = old
            .static_mounts
            .iter()
            .filter(|(path, _)| !snapshot.static_mounts.contains_key(*path))
            .map(|(_, mount)| mount.clone())
            .collect();
        snapshot.committed_at = crate::management::unix_ms();
        let generation = snapshot.generation;
        let snapshot = Arc::new(snapshot);
        let mut disabled = None;
        runtime.dynamic_mounts.commit(&added, capacity, || {
            snapshot.apply_silence();
            match hls {
                HlsChange::Keep => {}
                HlsChange::Enable(new) => {
                    runtime.swap_hls(Some(Arc::new(*new)));
                }
                HlsChange::Disable => disabled = runtime.swap_hls(None),
            }
            runtime.config.store(snapshot)
        })?;
        if let Some(hls) = disabled {
            tracing::info!("HLS disabled by reload; releasing its streams");
            hls.close();
        }
        for mount in removed {
            tracing::warn!(mount = %mount.path, "mount removed by reload; disconnecting its source and listeners");
            mount.shutdown();
        }
        Ok(generation)
    }
    pub fn generation(&self) -> u64 {
        self.runtime.config.load().generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{protocol::SourceMetadata, server::Server};
    use base64::{Engine, engine::general_purpose::STANDARD};
    const SECRET: &str = "source-secret-0123456789abcdef";
    struct Files(PathBuf);
    impl Files {
        fn new() -> Result<Self, Error> {
            let mut id = [0; 8];
            getrandom::fill(&mut id).map_err(|_| Error::StateUnavailable)?;
            let dir = std::env::temp_dir().join(format!(
                "quikcast-reload-{}-{}",
                std::process::id(),
                u64::from_le_bytes(id)
            ));
            std::fs::create_dir(&dir)?;
            Ok(Self(dir))
        }
        fn path(&self) -> PathBuf {
            self.0.join("quikcast.toml")
        }
        fn write(&self, text: &str) -> Result<(), Error> {
            Ok(std::fs::write(self.path(), text)?)
        }
    }
    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn text(extra: &str) -> String {
        format!(
            "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n{extra}\n[limits]\nmax_connections=64\nmax_handshakes=16\nmax_listeners=8\nlisteners_per_mount=8\n[[mounts]]\npath='/a'\nsecret='{SECRET}'\n[[mounts]]\npath='/b'\nsecret='{SECRET}'\n[[mounts]]\npath='/c'\nsecret='{SECRET}'\n"
        )
    }
    fn authorization(secret: &str) -> http::HeaderValue {
        // Constants supplied by the test are validated by the normal auth parser.
        http::HeaderValue::from_str(&format!(
            "Basic {}",
            STANDARD.encode(format!("source:{secret}"))
        ))
        .unwrap_or_else(|_| http::HeaderValue::from_static("invalid"))
    }
    fn with_mounts(base: &str, remove: &str, add: &str) -> String {
        let drop = format!("[[mounts]]\npath='{remove}'\nsecret='{SECRET}'\n");
        let mut text = base.replace(&drop, "");
        text.push_str(&format!("[[mounts]]\npath='{add}'\nsecret='{SECRET}'\n"));
        text
    }
    #[tokio::test]
    async fn reload_adds_and_removes_mounts_without_touching_the_rest()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = Files::new()?;
        let original = text("");
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        let runtime = &server.runtime;
        let kept = runtime.mounts()["/a"].clone();
        let mut kept_source = kept.claim(SourceMetadata::default())?;
        kept_source.start()?;
        let removed = runtime.mounts()["/b"].clone();
        let mut removed_source = removed.claim(SourceMetadata::default())?;
        removed_source.start()?;
        assert!(runtime.mount("/d")?.is_none());

        files.write(&with_mounts(&original, "/b", "/d"))?;
        server.reload_handle().reload().await?;

        assert!(Arc::ptr_eq(&kept, &runtime.mounts()["/a"]));
        assert!(!kept_source.generation.cancelled.is_cancelled());
        assert!(removed_source.generation.cancelled.is_cancelled());
        assert!(runtime.mount("/b")?.is_none());
        assert!(runtime.config.load().mounts.contains_key("/d"));
        assert!(!runtime.config.load().mounts.contains_key("/b"));
        let mut added = runtime.mounts()["/d"].claim(SourceMetadata::default())?;
        added.start()?;
        // The removed mount's old handle refuses new encoders instead of resurrecting it.
        assert!(matches!(
            removed.claim(SourceMetadata::default()).map(|_| ()),
            Err(Error::ShuttingDown)
        ));
        let mut keys: Vec<_> = runtime.mounts().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["/a", "/c", "/d"]);
        Ok(())
    }
    #[tokio::test]
    async fn reload_rejects_a_path_held_by_an_encoder_created_mount()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = Files::new()?;
        let base = text(&format!(
            "[sources]\nallow_dynamic_mounts=true\nsecret='{SECRET}'"
        ));
        files.write(&base)?;
        let server = Server::from_path(&files.path())?;
        let r = &server.runtime;
        let request = crate::protocol::parse(format!("PUT /live HTTP/1.1\r\nHost: x\r\nContent-Type: audio/mpeg\r\nAuthorization: Basic {}\r\n\r\n", STANDARD.encode(format!("source:{SECRET}"))).as_bytes())?;
        let mut source = crate::ingest::admit(&request, r, &r.config.load())?;
        source.start()?;
        let committed = r.config.load_full();
        files.write(&format!(
            "{base}[[mounts]]\npath='/live'\nsecret='{SECRET}'\n"
        ))?;
        assert!(server.reload_handle().reload().await.is_err());
        assert!(Arc::ptr_eq(&committed, &r.config.load_full()));
        assert!(!source.generation.cancelled.is_cancelled());
        assert_eq!(r.mounts().len(), 3);
        // Once the encoder leaves, the same reload succeeds and the path becomes configured.
        drop(source);
        server.reload_handle().reload().await?;
        assert!(r.mounts().contains_key("/live"));
        assert!(matches!(
            r.dynamic_mounts
                .claim("/live", SourceMetadata::default(), r)
                .map(|_| ()),
            Err(Error::NotFound)
        ));
        Ok(())
    }
    #[tokio::test]
    async fn changing_a_mount_listener_limit_still_needs_a_restart()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = Files::new()?;
        let original = text("");
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        files.write(&original.replacen("path='/a'", "path='/a'\nlistener_limit=2", 1))?;
        let error = server
            .reload_handle()
            .reload()
            .await
            .err()
            .ok_or("listener_limit change accepted")?;
        assert!(format!("{error:#}").contains("mounts.listener_limit"));
        assert_eq!(server.reload_handle().generation(), 1);
        Ok(())
    }
    #[tokio::test]
    async fn reload_refuses_to_exceed_the_mount_or_budget_limits()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = Files::new()?;
        let original = text("");
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        let mut too_many = original.clone();
        for index in 0..64 {
            too_many.push_str(&format!(
                "[[mounts]]\npath='/x{index}'\nsecret='{SECRET}'\n"
            ));
        }
        files.write(&too_many)?;
        assert!(server.reload_handle().reload().await.is_err());
        assert_eq!(server.reload_handle().generation(), 1);
        assert_eq!(server.runtime.mounts().len(), 3);
        Ok(())
    }
    #[tokio::test]
    async fn dynamic_only_server_can_disable_creation_without_closing_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = Files::new()?;
        let text = format!(
            "listen='127.0.0.1:0'\nadmin_listen='127.0.0.1:0'\n[sources]\nallow_dynamic_mounts=true\nsecret='{SECRET}'"
        );
        files.write(&text)?;
        let server = Server::from_path(&files.path())?;
        let request = crate::protocol::parse(format!("SOURCE /dynamic ICE/1.0\r\nContent-Type: audio/mpeg\r\nAuthorization: Basic {}\r\n\r\n", STANDARD.encode(format!("source:{SECRET}"))).as_bytes())?;
        let mut source =
            crate::ingest::admit(&request, &server.runtime, &server.runtime.config.load())?;
        source.start()?;
        files.write(&text.replace("allow_dynamic_mounts=true", "allow_dynamic_mounts=false"))?;
        server.reload_handle().reload().await?;
        assert!(!source.generation.cancelled.is_cancelled());
        drop(source);
        assert!(matches!(
            crate::ingest::admit(&request, &server.runtime, &server.runtime.config.load()),
            Err(Error::NotFound)
        ));
        Ok(())
    }
    #[tokio::test]
    async fn dynamic_enable_disable_rotation_defaults_and_failed_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = Files::new()?;
        files.write(&text(""))?;
        let server = Server::from_path(&files.path())?;
        let r = &server.runtime;
        let request = |secret: &str| {
            crate::protocol::parse(format!("PUT /dynamic HTTP/1.1\r\nHost: x\r\nContent-Type: audio/mpeg\r\nAuthorization: Basic {}\r\n\r\n", STANDARD.encode(format!("source:{secret}"))).as_bytes())
        };
        assert!(matches!(
            crate::ingest::admit(&request(SECRET)?, r, &r.config.load()),
            Err(Error::NotFound)
        ));
        std::fs::write(files.0.join("global"), SECRET)?;
        let enabled = text(
            "[sources]\nallow_dynamic_mounts=true\nsecret_file='global'\n[sources.defaults]\nname='Old'",
        );
        files.write(&enabled)?;
        server.reload_handle().reload().await?;
        let mut source = crate::ingest::admit(&request(SECRET)?, r, &r.config.load())?;
        source.start()?;
        std::fs::write(files.0.join("global"), "rotated-global-secret-0123456789")?;
        files.write(&enabled.replace("name='Old'", "name='New'"))?;
        server.reload_handle().reload().await?;
        assert!(!source.generation.cancelled.is_cancelled());
        assert_eq!(source.generation.metadata.headers["icy-name"], "Old");
        assert!(matches!(
            crate::ingest::admit(&request(SECRET)?, r, &r.config.load()),
            Err(Error::Unauthorized)
        ));
        std::fs::remove_file(files.0.join("global"))?;
        let committed = r.config.load_full();
        assert!(server.reload_handle().reload().await.is_err());
        assert!(Arc::ptr_eq(&committed, &r.config.load_full()));
        drop(source);
        let source = crate::ingest::admit(
            &request("rotated-global-secret-0123456789")?,
            r,
            &r.config.load(),
        )?;
        assert_eq!(source.generation.metadata.headers["icy-name"], "New");
        std::fs::write(files.0.join("global"), "rotated-global-secret-0123456789")?;
        files.write(&enabled.replace("allow_dynamic_mounts=true", "allow_dynamic_mounts=false"))?;
        server.reload_handle().reload().await?;
        assert!(!source.generation.cancelled.is_cancelled());
        assert!(r.mount("/dynamic")?.is_some());
        drop(source);
        assert!(r.mount("/dynamic")?.is_none());
        assert!(matches!(
            crate::ingest::admit(
                &request("rotated-global-secret-0123456789")?,
                r,
                &r.config.load()
            ),
            Err(Error::NotFound)
        ));
        Ok(())
    }
    #[tokio::test]
    async fn reloaded_source_defaults_reach_declared_mounts_on_reconnect() -> Result<(), Error> {
        let files = Files::new()?;
        let original = text("[sources.defaults]\ngenre='Old'");
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        let r = &server.runtime;
        let request = crate::protocol::parse(
            format!(
                "PUT /a HTTP/1.1\r\nHost: x\r\nContent-Type: audio/mpeg\r\nAuthorization: Basic {}\r\n\r\n",
                STANDARD.encode(format!("source:{SECRET}"))
            )
            .as_bytes(),
        )?;
        let mut source = crate::ingest::admit(&request, r, &r.config.load())?;
        source.start()?;
        files.write(&original.replace("genre='Old'", "genre='New'"))?;
        server.reload_handle().reload().await?;
        assert!(!source.generation.cancelled.is_cancelled());
        assert_eq!(source.generation.metadata.headers["icy-genre"], "Old");
        drop(source);
        let mut source = crate::ingest::admit(&request, r, &r.config.load())?;
        source.start()?;
        assert_eq!(source.generation.metadata.headers["icy-genre"], "New");
        // A mount's own key is added, then removed, by reload alone.
        files.write(&original.replace("path='/a'", "path='/a'\ngenre='Mount'"))?;
        server.reload_handle().reload().await?;
        assert!(!source.generation.cancelled.is_cancelled());
        assert_eq!(source.generation.metadata.headers["icy-genre"], "New");
        drop(source);
        let source = crate::ingest::admit(&request, r, &r.config.load())?;
        assert_eq!(source.generation.metadata.headers["icy-genre"], "Mount");
        drop(source);
        files.write(&original)?;
        server.reload_handle().reload().await?;
        let source = crate::ingest::admit(&request, r, &r.config.load())?;
        assert_eq!(source.generation.metadata.headers["icy-genre"], "Old");
        Ok(())
    }
    #[tokio::test]
    async fn failure_keeps_identical_snapshot_and_media_generation() -> Result<(), Error> {
        let files = Files::new()?;
        let original = text("");
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        let runtime = &server.runtime;
        let initial = runtime.config.load_full();
        let mut source = runtime.mounts()["/a"].claim(SourceMetadata::default())?;
        source.start()?;
        for invalid in [
            "invalid [toml".to_owned(),
            original.replace("path='/b'", "path='/a'"),
            original.replace("path='/a'", "path='/a'\nfallback='/missing'"),
            original
                .replace("path='/a'", "path='/a'\nfallback='/b'")
                .replace("path='/b'", "path='/b'\nfallback='/a'"),
            format!(
                "{}\n[mounts.source_access]\nip_allow=['192.0.2.0/99']",
                original
            ),
            format!(
                "{}\n[mounts.access]\nuser_agent_allow=['regex:.*']",
                original
            ),
            format!("{}\n[mounts.access]\ncountries_allow=['ZZ']", original),
            original.replace(&format!("secret='{SECRET}'"), "secret_file='missing'"),
            original.replace("listen='127.0.0.1:0'", "listen='127.0.0.1:8888'"),
            original.replace(
                "admin_listen='127.0.0.1:0'",
                "admin_listen='127.0.0.1:9999'",
            ),
            original.replace("max_connections=64", "max_connections=65"),
            original.replace("path='/a'", "path='/a'\nlistener_limit=5"),
            text("log_filter='quikcast=debug'"),
        ] {
            files.write(&invalid)?;
            assert!(server.reload_handle().reload().await.is_err());
            assert!(Arc::ptr_eq(&initial, &runtime.config.load_full()));
            assert!(!source.generation.cancelled.is_cancelled());
            assert_eq!(
                runtime.mounts()["/a"]
                    .snapshot()?
                    .source
                    .ok_or(Error::StateUnavailable)?
                    .generation,
                source.generation.id
            );
        }
        files.write(&original)?;
        assert_eq!(server.reload_handle().reload().await?, 2);
        assert_eq!(
            runtime
                .metrics
                .config_reload_failures
                .load(Ordering::Relaxed),
            13
        );
        Ok(())
    }
    #[tokio::test]
    async fn reload_turns_hls_on_and_off_without_a_restart() -> Result<(), Error> {
        let files = Files::new()?;
        let off = text("");
        let hls = |extra: &str| {
            text(&format!(
                "[hls]\nsecret='hls-ingest-secret-0123456789abcdef'\n{extra}"
            ))
        };
        let on = hls("");
        files.write(&off)?;
        let server = Server::from_path(&files.path())?;
        let runtime = server.runtime.clone();
        let handle = server.reload_handle();
        assert!(runtime.hls().is_none());

        files.write(&on)?;
        assert_eq!(handle.reload().await?, 2);
        let enabled = runtime.hls().ok_or(Error::StateUnavailable)?;
        assert!(runtime.config.load().hls_credential.is_some());

        // Credentials and CORS keep reloading without replacing the running instance.
        files.write(&hls("cors_origin='*'"))?;
        assert_eq!(handle.reload().await?, 3);
        assert!(Arc::ptr_eq(
            &enabled,
            &runtime.hls().ok_or(Error::StateUnavailable)?
        ));

        // Capacity settings stay fixed while HLS is running.
        files.write(&hls("max_streams=3"))?;
        assert!(matches!(
            handle.reload().await.map_err(|e| e.to_string()),
            Err(message) if message.contains("hls")
        ));
        assert!(Arc::ptr_eq(
            &enabled,
            &runtime.hls().ok_or(Error::StateUnavailable)?
        ));

        files.write(&off)?;
        assert_eq!(handle.reload().await?, 4);
        assert!(runtime.hls().is_none());
        assert!(runtime.config.load().hls_credential.is_none());

        // Back on, with new capacities this time because HLS was off.
        files.write(&hls("max_streams=3"))?;
        assert_eq!(handle.reload().await?, 5);
        assert!(runtime.hls().is_some());
        Ok(())
    }
    #[tokio::test]
    async fn trusted_proxy_manual_and_provider_reload_is_atomic() -> Result<(), Error> {
        let files = Files::new()?;
        files.write(&text(""))?;
        let server = Server::from_path(&files.path())?;
        let handle = server.reload_handle();
        let manual = [127, 0, 0, 1].into();
        let cloudflare = [173, 245, 48, 10].into();
        for (generation, fields, has_manual, has_provider) in [
            (2, "ips=['127.0.0.1']", true, false),
            (3, "ips=[]", false, false),
            (4, "providers=['cloudflare']", false, true),
            (5, "providers=[]", false, false),
            (6, "ips=['127.0.0.1']\nproviders=['cloudflare']", true, true),
            (7, "ips=['192.0.2.10']\nproviders=[]", false, false),
            (8, "ips=['127.0.0.1']\nproviders=['cloudflare']", true, true),
        ] {
            files.write(&text(&format!("[trusted_proxies]\n{fields}")))?;
            assert_eq!(handle.reload().await?, generation);
            let snapshot = server.runtime.config.load_full();
            assert_eq!(snapshot.trusted_proxies.contains(manual), has_manual);
            assert_eq!(
                snapshot.trusted_proxies.is_cloudflare(cloudflare),
                has_provider
            );
        }
        let previous = server.runtime.config.load_full();
        for (fields, diagnostic) in [
            (
                "ips=['192.0.2.10','10.0.0.999']\nproviders=[]",
                "trusted_proxies.ips[1]",
            ),
            (
                "ips=['192.0.2.10']\nproviders=['cloudfare']",
                "trusted_proxies.providers[0]",
            ),
        ] {
            files.write(&text(&format!("[trusted_proxies]\n{fields}")))?;
            let error = handle.reload().await.err().ok_or(Error::StateUnavailable)?;
            assert!(error.to_string().contains(diagnostic), "{error}");
            let active = server.runtime.config.load_full();
            assert!(Arc::ptr_eq(&previous, &active));
            assert!(active.trusted_proxies.contains(manual));
            assert!(active.trusted_proxies.is_cloudflare(cloudflare));
            assert!(!active.trusted_proxies.contains([192, 0, 2, 10].into()));
        }
        Ok(())
    }
    #[tokio::test]
    async fn secret_files_acl_proxy_and_fallback_commit_together() -> Result<(), Error> {
        let files = Files::new()?;
        std::fs::write(files.0.join("source"), SECRET)?;
        let original = text(
            "[trusted_proxies]\nips=['127.0.0.1']\n[management]\ntoken='old-management-token-0123456789abcdef'",
        )
        .replace(&format!("secret='{SECRET}'"), "secret_file='source'")
        .replace("path='/a'", "path='/a'\nfallback='/b'");
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        let old = server.runtime.config.load_full();
        let mut b = server.runtime.mounts()["/b"].claim(SourceMetadata::default())?;
        b.start()?;
        let mut c = server.runtime.mounts()["/c"].claim(SourceMetadata::default())?;
        c.start()?;
        let permits = Arc::new(tokio::sync::Semaphore::new(4));
        let old_listener = old.routes.listener(
            "/a",
            &permits,
            Default::default(),
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            false,
        )?;
        std::fs::write(files.0.join("source"), "rotated-source-secret-0123456789")?;
        files.write(&original.replace("fallback='/b'", "fallback='/c'")
            .replace("[trusted_proxies]\nips=['127.0.0.1']", "[trusted_proxies]\nips=['192.0.2.0/24']")
            .replace("old-management-token", "new-management-token")
            .replace("path='/a'\nfallback='/c'\nsecret_file='source'", "path='/a'\nfallback='/c'\nsecret_file='source'\n[mounts.source_access]\nip_deny=['127.0.0.1']\n[mounts.access]\nuser_agent_deny=['exact:blocked']"))?;
        assert_eq!(server.reload_handle().reload().await?, 2);
        let new = server.runtime.config.load_full();
        assert!(
            new.mounts["/a"]
                .credential
                .accepts(Some(&authorization("rotated-source-secret-0123456789")))
        );
        assert!(
            !new.mounts["/a"]
                .credential
                .accepts(Some(&authorization(SECRET)))
        );
        assert!(
            old.mounts["/a"]
                .credential
                .accepts(Some(&authorization(SECRET)))
        );
        assert!(
            new.mounts["/a"]
                .source_access
                .evaluate(Some([127, 0, 0, 1].into()))
                .is_err()
        );
        assert!(
            old.mounts["/a"]
                .source_access
                .evaluate(Some([127, 0, 0, 1].into()))
                .is_ok()
        );
        assert!(
            new.access
                .evaluate(
                    [127, 0, 0, 1].into(),
                    Some("blocked"),
                    Some(&new.mounts["/a"].access)
                )
                .is_err()
        );
        assert!(!new.trusted_proxies.contains([127, 0, 0, 1].into()));
        let new_listener = new.routes.listener(
            "/a",
            &permits,
            Default::default(),
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            false,
        )?;
        assert!(Arc::ptr_eq(&old_listener.generation, &b.generation));
        assert!(Arc::ptr_eq(&new_listener.generation, &c.generation));
        assert!(!old_listener.generation.cancelled.is_cancelled());
        Ok(())
    }
    #[tokio::test]
    async fn ip_list_file_edits_apply_on_reload_and_missing_files_preserve_config()
    -> Result<(), Error> {
        let files = Files::new()?;
        std::fs::write(files.0.join("blocked.txt"), "203.0.113.0/24\n")?;
        files.write(&text("[access]\nip_deny_file='blocked.txt'"))?;
        let server = Server::from_path(&files.path())?;
        let old = server.runtime.config.load_full();
        assert!(
            old.access
                .evaluate([203, 0, 113, 8].into(), None, None)
                .is_err()
        );
        std::fs::write(
            files.0.join("blocked.txt"),
            "203.0.113.0/24\n198.51.100.9\n",
        )?;
        assert_eq!(server.reload_handle().reload().await?, 2);
        let new = server.runtime.config.load_full();
        assert!(
            new.access
                .evaluate([198, 51, 100, 9].into(), None, None)
                .is_err()
        );
        assert!(
            old.access
                .evaluate([198, 51, 100, 9].into(), None, None)
                .is_ok()
        );
        std::fs::remove_file(files.0.join("blocked.txt"))?;
        assert!(server.reload_handle().reload().await.is_err());
        assert!(Arc::ptr_eq(&new, &server.runtime.config.load_full()));
        Ok(())
    }
    #[tokio::test]
    async fn same_path_mmdb_refresh_and_corrupt_replacement_are_transactional() -> Result<(), Error>
    {
        let files = Files::new()?;
        let fixture = include_bytes!("../fixtures/geoip/GeoIP2-Country-Test.mmdb");
        std::fs::write(files.0.join("country.mmdb"), fixture)?;
        let original = text("[access]\ngeoip_database='country.mmdb'\ncountries_allow=['GB']");
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        let ip = [81, 2, 69, 160].into();
        let initial = server.runtime.config.load_full();
        assert!(initial.access.evaluate(ip, None, None).is_ok());
        std::fs::write(files.0.join("country.mmdb"), b"corrupt")?;
        files.write(&original.replace("['GB']", "['GH']"))?;
        assert!(server.reload_handle().reload().await.is_err());
        assert!(Arc::ptr_eq(&initial, &server.runtime.config.load_full()));
        // Same-width replacement changes the fixture's ISO record, preserving encoding.
        let mut replacement = fixture.to_vec();
        let positions: Vec<_> = replacement
            .windows(3)
            .enumerate()
            .filter_map(|(i, w)| (w == b"\x42GB").then_some(i + 2))
            .collect();
        assert!(!positions.is_empty());
        for index in positions {
            replacement[index] = b'H';
        }
        std::fs::write(files.0.join("country.mmdb"), replacement)?;
        assert_eq!(server.reload_handle().reload().await?, 2);
        assert!(
            server
                .runtime
                .config
                .load()
                .access
                .evaluate(ip, None, None)
                .is_ok()
        );
        assert!(initial.access.evaluate(ip, None, None).is_ok());
        // Removing the explicit path switches back to the embedded snapshot.
        files.write(&text("[access]\ncountries_allow=['US']"))?;
        assert_eq!(server.reload_handle().reload().await?, 3);
        let bundled = server.runtime.config.load_full();
        assert!(
            bundled
                .access
                .evaluate([8, 8, 8, 8].into(), None, None)
                .is_ok()
        );
        assert!(bundled.access.evaluate(ip, None, None).is_err());
        // The old snapshot still owns its original database and policy.
        assert!(initial.access.evaluate(ip, None, None).is_ok());
        Ok(())
    }
    #[tokio::test]
    async fn relay_preparation_reuses_unchanged_and_rotates_changed_credentials()
    -> Result<(), Error> {
        let files = Files::new()?;
        std::fs::write(files.0.join("remote"), "remote-password")?;
        let original = format!(
            "{}\n[[relays]]\nmount='/a'\nurl='http://127.0.0.1:1/live'\nusername='remote'\nsecret_file='remote'",
            text("")
        );
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        let first = server.runtime.config.load_full();
        first.relays["/a"].command(false, None, &server.runtime)?;
        server.reload_handle().reload().await?;
        assert!(Arc::ptr_eq(
            &first.relays["/a"],
            &server.runtime.config.load().relays["/a"]
        ));
        std::fs::write(files.0.join("remote"), "rotated-remote-password")?;
        server.reload_handle().reload().await?;
        let changed = server.runtime.config.load_full();
        assert!(!Arc::ptr_eq(&first.relays["/a"], &changed.relays["/a"]));
        assert!(!changed.relays["/a"].snapshot()?.desired_running);
        std::fs::remove_file(files.0.join("remote"))?;
        assert!(server.reload_handle().reload().await.is_err());
        assert!(Arc::ptr_eq(&changed, &server.runtime.config.load_full()));
        files.write(&text(""))?;
        server.reload_handle().reload().await?;
        assert!(server.runtime.config.load().relays.is_empty());
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn readers_never_observe_mixed_policies_and_reload_calls_serialize() -> Result<(), Error>
    {
        let files = Files::new()?;
        files.write(&text(""))?;
        let server = Server::from_path(&files.path())?;
        let runtime = server.runtime.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader_stop = stop.clone();
        let reader = std::thread::spawn(move || {
            while !reader_stop.load(Ordering::Relaxed) {
                let config = runtime.config.load();
                let old_auth = config.mounts["/a"]
                    .credential
                    .accepts(Some(&authorization(SECRET)));
                let allowed = config
                    .access
                    .evaluate([127, 0, 0, 1].into(), None, None)
                    .is_ok();
                assert_eq!(old_auth, allowed);
            }
        });
        let changed = text("[access]\nip_deny=['127.0.0.1']")
            .replace(SECRET, "rotated-source-secret-0123456789");
        files.write(&changed)?;
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..16 {
            let handle = server.reload_handle();
            tasks.spawn(async move { handle.reload().await });
        }
        while let Some(result) = tasks.join_next().await {
            result.map_err(|_| Error::StateUnavailable)??;
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().map_err(|_| Error::StateUnavailable)?;
        assert_eq!(server.reload_handle().generation(), 17);
        Ok(())
    }
    #[tokio::test]
    async fn signed_admission_retains_coherent_key_and_ttl_snapshot() -> Result<(), Error> {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        let files = Files::new()?;
        let old_key = b"0123456789abcdef0123456789abcdef";
        let new_key = b"rotated-signing-key-0123456789abcdef";
        std::fs::write(files.0.join("listener"), old_key)?;
        let original = text("").replace(&format!("path='/a'\nsecret='{SECRET}'"), &format!("path='/a'\nsecret='{SECRET}'\n[mounts.listener_auth]\ntype='signed_url'\nsecret_file='listener'\nmax_ttl_seconds=100"));
        files.write(&original)?;
        let server = Server::from_path(&files.path())?;
        let admitted = server.runtime.config.load_full(); // Pause request before auth.
        std::fs::write(files.0.join("listener"), new_key)?;
        files.write(&original.replace("max_ttl_seconds=100", "max_ttl_seconds=1"))?;
        server.reload_handle().reload().await?;
        let current = server.runtime.config.load_full();
        let now = crate::management::unix_ms() / 1000;
        let sign = |key: &[u8], expires| -> Result<String, Error> {
            let mut mac =
                Hmac::<Sha256>::new_from_slice(key).map_err(|_| Error::StateUnavailable)?;
            mac.update(format!("/a\n{expires}").as_bytes());
            Ok(format!(
                "expires={expires}&sig={}",
                URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
            ))
        };
        let old_query = sign(old_key, now + 50)?;
        assert!(
            admitted.mounts["/a"]
                .listener_auth
                .verify("/a", &old_query, None)
                .is_ok()
        );
        assert!(
            current.mounts["/a"]
                .listener_auth
                .verify("/a", &old_query, None)
                .is_err()
        );
        assert!(
            current.mounts["/a"]
                .listener_auth
                .verify("/a", &sign(new_key, now + 50)?, None)
                .is_err()
        );
        assert!(
            current.mounts["/a"]
                .listener_auth
                .verify("/a", &sign(new_key, now + 1)?, None)
                .is_ok()
        );
        Ok(())
    }
}
