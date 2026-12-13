//! Primary and replica servers. A **primary** lists the streams it carries; a **replica**
//! polls that list and relays each stream, creating and removing mounts as the list
//! changes. Replica mounts are ordinary mounts and relays injected into the configuration,
//! so they use the same reload, limit and relay machinery as hand-written ones.
use crate::{
    auth::Credential,
    config::{Config, MountConfig},
    error::Error,
    relay::{
        config::{Endpoint, MAX_RELAYS, RelayConfig, WORKER_RESERVATION},
        transport::{TaskScope, Transport},
    },
    server::Runtime,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http::HeaderValue;
use http_body_util::BodyExt;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Most mounts a replica will create, before the global mount and relay limits.
pub(crate) const MAX_STREAMS: usize = 48;
const LIST_LIMIT: usize = 256 * 1024;
/// Set on the audio requests a replica makes, so the primary never redirects them.
const REPLICA_MARK: &str = "x-quikcast-replica";
const ANNOUNCE_URL: &str = "x-quikcast-replica-url";
const ANNOUNCE_STREAMS: &str = "x-quikcast-replica-streams";
const ANNOUNCE_REFRESH: &str = "x-quikcast-replica-refresh";
const MAX_PEERS: usize = 64;

fn default_username() -> String {
    "replica".into()
}

/// Share the list of this server's streams with replicas.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrimaryConfig {
    #[serde(default = "default_username")]
    pub username: String,
    pub secret: Option<String>,
    pub secret_file: Option<PathBuf>,
    /// Only list these mounts. Omit to list every public mount.
    pub share: Option<Vec<String>>,
    /// Send new listeners to replicas once a mount has this many. `0` sends everyone.
    /// Omit to never redirect.
    pub redirect_after: Option<usize>,
}
impl PrimaryConfig {
    pub(crate) fn credential(&self) -> Result<Credential, Error> {
        crate::config::load_credential(&self.username, &self.secret, &self.secret_file)
    }
    pub(crate) fn validate(&self) -> Result<(), Error> {
        for path in self.share.iter().flatten() {
            if !crate::protocol::valid_mount_path(path).unwrap_or(false) {
                return Err(Error::validation(
                    "share",
                    format!("{path:?} is not a valid mount path"),
                ));
            }
        }
        Ok(())
    }
}

/// Copy the streams of another Quikcast server.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplicaConfig {
    /// Address of the primary, such as `https://radio.example.com`.
    pub primary: String,
    #[serde(default = "default_username")]
    pub username: String,
    pub secret: Option<String>,
    pub secret_file: Option<PathBuf>,
    /// Seconds between checks of the primary's stream list.
    #[serde(default = "default_refresh")]
    pub refresh_secs: u64,
    /// Connect to the primary only while someone listens (default).
    #[serde(default = "default_on_demand")]
    pub on_demand: bool,
    /// Most streams to replicate.
    #[serde(default = "default_max_streams")]
    pub max_streams: usize,
    /// Only replicate these mounts. Omit to replicate everything the primary lists.
    pub only: Option<Vec<String>>,
    /// This replica's own public address. When set, the primary may redirect listeners here.
    pub public_url: Option<String>,
}
fn default_refresh() -> u64 {
    30
}
fn default_on_demand() -> bool {
    true
}
fn default_max_streams() -> usize {
    16
}
/// `https://host:port` with no path, query or credentials.
fn origin(url: &str) -> Result<String, Error> {
    let endpoint = Endpoint::parse(url)?;
    let path = endpoint.uri.path();
    if (path != "/" && !path.is_empty()) || endpoint.uri.query().is_some() {
        return Err(Error::validation(
            "url",
            "must be a server address without a path, such as https://radio.example.com",
        ));
    }
    let authority = endpoint
        .uri
        .authority()
        .ok_or(Error::StateUnavailable)?
        .as_str();
    Ok(format!(
        "{}://{authority}",
        if endpoint.tls { "https" } else { "http" }
    ))
}
impl ReplicaConfig {
    /// `https://host:port` with no path, query or credentials.
    fn base(&self) -> Result<String, Error> {
        origin(&self.primary).map_err(|e| e.context("primary"))
    }
    pub(crate) fn validate(&self) -> Result<(), Error> {
        self.base()?;
        if let Some(url) = &self.public_url {
            origin(url).map_err(|e| e.context("public_url"))?;
        }
        if !(5..=3600).contains(&self.refresh_secs) {
            return Err(Error::validation("refresh_secs", "must be 5..=3600"));
        }
        if !(1..=MAX_STREAMS).contains(&self.max_streams) {
            return Err(Error::validation(
                "max_streams",
                format!("must be 1..={MAX_STREAMS}"),
            ));
        }
        for path in self.only.iter().flatten() {
            if !crate::protocol::valid_mount_path(path).unwrap_or(false) {
                return Err(Error::validation(
                    "only",
                    format!("{path:?} is not a valid mount path"),
                ));
            }
        }
        self.authorization()?;
        Ok(())
    }
    fn authorization(&self) -> Result<HeaderValue, Error> {
        if self.username.is_empty()
            || self.username.len() > 64
            || self.username.contains(':')
            || self.username.bytes().any(|b| !b.is_ascii_graphic())
        {
            return Err(Error::validation(
                "username",
                "must contain 1..=64 printable non-space bytes without colon",
            ));
        }
        let secret = match (&self.secret, &self.secret_file) {
            (Some(secret), None) => secret.clone().into_bytes(),
            (None, Some(path)) => crate::secrets::read(path, "secret_file", 512)?,
            _ => {
                return Err(Error::validation(
                    "secret/secret_file",
                    "configure exactly one of secret or secret_file",
                ));
            }
        };
        if secret.is_empty() || secret.len() > 512 || secret.iter().any(|b| !b.is_ascii_graphic()) {
            return Err(Error::validation(
                "secret/secret_file",
                "must contain 1..=512 printable non-space bytes",
            ));
        }
        let mut credentials = self.username.clone().into_bytes();
        credentials.push(b':');
        credentials.extend(secret);
        let mut value =
            HeaderValue::from_str(&format!("Basic {}", STANDARD.encode(credentials)))
                .map_err(|_| Error::Configuration("replica credentials cannot be encoded"))?;
        value.set_sensitive(true);
        Ok(value)
    }
}

/// What a snapshot keeps of `[primary]`.
pub(crate) struct PrimaryService {
    pub credential: Arc<Credential>,
    pub share: Option<BTreeSet<String>>,
    pub redirect_after: Option<usize>,
}
impl PrimaryService {
    pub(crate) fn prepare(config: &PrimaryConfig) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            credential: Arc::new(config.credential()?),
            share: config.share.as_ref().map(|s| s.iter().cloned().collect()),
            redirect_after: config.redirect_after,
        })
    }
}
/// What a snapshot keeps of `[replica]`.
pub(crate) struct ReplicaService {
    pub config: Arc<ReplicaConfig>,
    authorization: HeaderValue,
}
impl ReplicaService {
    pub(crate) fn prepare(config: &ReplicaConfig) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            authorization: config.authorization()?,
            config: Arc::new(ReplicaConfig {
                primary: config.primary.clone(),
                username: config.username.clone(),
                secret: None,
                secret_file: None,
                refresh_secs: config.refresh_secs,
                on_demand: config.on_demand,
                max_streams: config.max_streams,
                only: config.only.clone(),
                public_url: config.public_url.clone(),
            }),
        })
    }
}

/// The streams a replica currently follows, with the internal password of each mount.
#[derive(Default)]
pub(crate) struct State {
    streams: Mutex<BTreeMap<String, String>>,
}
impl State {
    /// Replace the followed set. Returns whether it changed.
    fn set(&self, paths: &BTreeSet<String>) -> bool {
        let Ok(mut streams) = self.streams.lock() else {
            return false;
        };
        if streams.keys().eq(paths.iter()) {
            return false;
        }
        let mut next = BTreeMap::new();
        for path in paths {
            let secret = streams.remove(path).unwrap_or_else(|| {
                let mut random = [0u8; 16];
                let _ = getrandom::fill(&mut random);
                random.iter().map(|b| format!("{b:02x}")).collect()
            });
            next.insert(path.clone(), secret);
        }
        *streams = next;
        true
    }
    fn clear(&self) -> bool {
        self.set(&BTreeSet::new())
    }
    fn paths(&self) -> Vec<String> {
        self.streams
            .lock()
            .map(|streams| streams.keys().cloned().collect())
            .unwrap_or_default()
    }
    pub(crate) fn contains(&self, path: &str) -> bool {
        self.streams
            .lock()
            .is_ok_and(|streams| streams.contains_key(path))
    }
    /// Add the followed streams to a freshly loaded configuration. Streams that would not
    /// fit the mount or relay limits are left out rather than failing the reload.
    pub(crate) fn apply(&self, config: &mut Config) {
        let Some(replica) = &config.replica else {
            return;
        };
        let Ok(base) = replica.base() else {
            return;
        };
        let Ok(streams) = self.streams.lock() else {
            return;
        };
        let configured: BTreeSet<_> = config.mounts.iter().map(|m| m.path.clone()).collect();
        let relay_room = MAX_RELAYS
            .min(config.limits.relay_allocation_budget / WORKER_RESERVATION)
            .saturating_sub(config.relays.len());
        let room = replica
            .max_streams
            .min(relay_room)
            .min(config.limits.max_mounts.saturating_sub(config.mounts.len()));
        let on_demand = replica.on_demand;
        let candidates: Vec<_> = streams
            .iter()
            .filter(|(path, _)| !configured.contains(*path))
            .collect();
        let additions: Vec<_> = candidates
            .iter()
            .take(room)
            .map(|(path, secret)| ((*path).clone(), (*secret).clone()))
            .collect();
        if additions.len() < candidates.len() {
            tracing::warn!(
                followed = additions.len(),
                "replica: some streams were left out because of mount, relay or max_streams limits"
            );
        }
        for (path, secret) in additions {
            config.relays.push(RelayConfig {
                mount: path.clone(),
                url: Some(format!("{base}{path}")),
                on_demand,
                max_redirects: 3,
                extra_headers: vec![(REPLICA_MARK.into(), "1".into())],
                ..RelayConfig::default()
            });
            config.mounts.push(MountConfig {
                path,
                fallback: None,
                username: "source".into(),
                secret: Some(secret),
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
        }
    }
}

/// Replicas that recently announced themselves, kept by a primary for listener redirects.
#[derive(Default)]
pub(crate) struct Peers {
    seen: Mutex<BTreeMap<String, Peer>>,
    next: std::sync::atomic::AtomicUsize,
}
struct Peer {
    streams: BTreeSet<String>,
    expires: std::time::Instant,
}
impl Peers {
    fn record(&self, url: String, streams: BTreeSet<String>, refresh: u64) {
        let Ok(mut seen) = self.seen.lock() else {
            return;
        };
        let now = std::time::Instant::now();
        seen.retain(|_, peer| peer.expires > now);
        if seen.len() >= MAX_PEERS && !seen.contains_key(&url) {
            return;
        }
        // Miss two refreshes in a row and the replica no longer receives listeners.
        let ttl = Duration::from_secs(refresh.saturating_mul(3).clamp(30, 3 * 3600));
        seen.insert(
            url,
            Peer {
                streams,
                expires: now + ttl,
            },
        );
    }
    /// The next live replica that carries `path`, taking turns.
    fn pick(&self, path: &str) -> Option<String> {
        let seen = self.seen.lock().ok()?;
        let now = std::time::Instant::now();
        let live: Vec<_> = seen
            .iter()
            .filter(|(_, peer)| peer.expires > now && peer.streams.contains(path))
            .map(|(url, _)| url.clone())
            .collect();
        if live.is_empty() {
            return None;
        }
        let turn = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        live.get(turn % live.len()).cloned()
    }
}

/// A `302` sending this listener to a replica, when the primary is configured to and
/// a live replica carries the mount. `full` means this server just refused the listener
/// for lack of room, which redirects regardless of how many are connected.
pub(crate) fn redirect(
    head: &crate::protocol::Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
    full: bool,
) -> Option<http::Response<crate::server::HttpBody>> {
    let after = config.primary.as_ref()?.redirect_after?;
    // A replica pulling audio from this primary must be served, not bounced onward.
    if head.headers.contains_key(REPLICA_MARK) {
        return None;
    }
    if !full {
        let mount = config.static_mounts.get(&head.path)?;
        if mount.listener_count() < after {
            return None;
        }
    }
    let target = runtime.peers.pick(&head.path)?;
    crate::observability::add(&runtime.metrics.listeners_redirected, 1);
    let mut response = crate::server::finite(http::StatusCode::FOUND, "");
    response.headers_mut().insert(
        http::header::LOCATION,
        HeaderValue::from_str(&format!("{target}{}", head.path)).ok()?,
    );
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    Some(response)
}

/// Handle `GET /api/streams` on the public listener, for replicas.
pub(crate) fn list(
    head: &crate::protocol::Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> http::Response<crate::server::HttpBody> {
    use http::StatusCode;
    let Some(primary) = &config.primary else {
        return crate::server::error_response(&Error::NotFound, &runtime.metrics);
    };
    if !primary
        .credential
        .accepts(head.headers.get("authorization"))
    {
        return crate::server::error_response(&Error::Unauthorized, &runtime.metrics);
    }
    announce(head, runtime);
    let mut streams = BTreeMap::new();
    for (path, settings) in &config.mounts {
        if settings.listener_auth.is_open() {
            let live = config
                .static_mounts
                .get(path)
                .is_some_and(|m| m.metadata().is_ok());
            streams.insert(path.clone(), live);
        }
    }
    for mount in runtime.dynamic_mounts.all().unwrap_or_default() {
        streams.insert(mount.path.clone(), mount.metadata().is_ok());
    }
    streams.retain(|path, _| {
        !runtime.replica.contains(path)
            && primary
                .share
                .as_ref()
                .is_none_or(|share| share.contains(path))
    });
    let body = serde_json::json!({
        "streams": streams
            .iter()
            .map(|(path, live)| serde_json::json!({"path": path, "live": live}))
            .collect::<Vec<_>>(),
    });
    let mut response = crate::server::finite(StatusCode::OK, body.to_string());
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    response
}

/// A replica that sends its own address and streams can be redirected to.
fn announce(head: &crate::protocol::Head, runtime: &Runtime) {
    let value = |name: &str| head.headers.get(name).and_then(|v| v.to_str().ok());
    let Some(url) = value(ANNOUNCE_URL).and_then(|url| origin(url).ok()) else {
        return;
    };
    let streams = value(ANNOUNCE_STREAMS)
        .unwrap_or_default()
        .split(',')
        .filter(|path| crate::protocol::valid_mount_path(path).unwrap_or(false))
        .map(str::to_owned)
        .take(MAX_STREAMS)
        .collect();
    let refresh = value(ANNOUNCE_REFRESH)
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    runtime.peers.record(url, streams, refresh);
}

#[derive(Deserialize)]
struct Listing {
    streams: Vec<ListedStream>,
}
#[derive(Deserialize)]
struct ListedStream {
    path: String,
}

async fn fetch(
    transport: &Transport,
    service: &ReplicaService,
    followed: Vec<String>,
    own: [SocketAddr; 2],
) -> Result<BTreeSet<String>, String> {
    let replica = &service.config;
    let url = format!("{}/api/streams", replica.base().map_err(|e| e.to_string())?);
    let endpoint = Endpoint::parse(&url).map_err(|e| e.to_string())?;
    let mut settings = RelayConfig {
        max_redirects: 2,
        ..RelayConfig::default()
    };
    if let Ok(public) = replica
        .public_url
        .as_deref()
        .map(origin)
        .transpose()
        .map(|url| url.unwrap_or_default())
        && !public.is_empty()
    {
        settings.extra_headers = vec![
            (ANNOUNCE_URL.into(), public),
            (ANNOUNCE_STREAMS.into(), followed.join(",")),
            (ANNOUNCE_REFRESH.into(), replica.refresh_secs.to_string()),
        ];
    }
    let scope = TaskScope::default();
    let result = async {
        let response = transport
            .open(
                &endpoint,
                &settings,
                Some(&service.authorization),
                &scope,
                own,
            )
            .await
            .map_err(|failure| format!("could not reach the primary ({failure:?})"))?;
        let status = response.status();
        if status == http::StatusCode::UNAUTHORIZED || status == http::StatusCode::FORBIDDEN {
            return Err("the primary rejected the replica username or password".to_owned());
        }
        if status == http::StatusCode::NOT_FOUND {
            return Err("the primary has no [primary] section".to_owned());
        }
        if !status.is_success() {
            return Err(format!("the primary answered with status {status}"));
        }
        let body = tokio::time::timeout(
            Duration::from_secs(10),
            http_body_util::Limited::new(response.into_body(), LIST_LIMIT).collect(),
        )
        .await
        .map_err(|_| "the primary's stream list timed out".to_owned())?
        .map_err(|_| "the primary's stream list was too large or cut off".to_owned())?
        .to_bytes();
        let listing: Listing = serde_json::from_slice(&body)
            .map_err(|_| "the primary's stream list was not understood".to_owned())?;
        Ok(listing.streams.into_iter().map(|s| s.path).collect())
    }
    .await;
    scope.close().await;
    result
}

/// Keep the followed set in step with the primary, reloading the configuration whenever
/// it changes. Failures never remove streams: a primary that is briefly unreachable
/// leaves existing relays and listeners alone.
pub(crate) async fn supervise(runtime: Arc<Runtime>, own: [SocketAddr; 2]) -> Result<(), Error> {
    if runtime.config_source.is_none() {
        if runtime.config.load().replica.is_some() {
            tracing::warn!("replica needs a configuration file path and is disabled");
        }
        return Ok(());
    }
    let mut transport: Option<Transport> = None;
    let handle = crate::reload::ReloadHandle {
        runtime: runtime.clone(),
    };
    let mut failing = false;
    let mut dirty = false;
    let mut seen = 0;
    loop {
        let snapshot = runtime.config.load_full();
        let delay = if let Some(service) = &snapshot.replica {
            if transport.is_none() {
                transport = Some(Transport::new()?);
            }
            let Some(client) = transport.as_ref() else {
                return Err(Error::StateUnavailable);
            };
            let fetched = tokio::select! {
                biased;
                _ = runtime.shutdown.cancelled() => return Ok(()),
                fetched = fetch(client, service, runtime.replica.paths(), own) => fetched,
            };
            match fetched {
                Ok(listed) => {
                    if failing {
                        tracing::info!("replica: the primary is reachable again");
                    }
                    failing = false;
                    let wanted: BTreeSet<String> = listed
                        .into_iter()
                        .filter(|path| crate::protocol::valid_mount_path(path).unwrap_or(false))
                        .filter(|path| {
                            service
                                .config
                                .only
                                .as_ref()
                                .is_none_or(|only| only.contains(path))
                        })
                        .take(runtime.limits.max_mounts)
                        .collect();
                    dirty |= runtime.replica.set(&wanted);
                }
                Err(reason) => {
                    if !failing {
                        tracing::warn!(
                            reason,
                            "replica: cannot read the primary's stream list; keeping current streams"
                        );
                    }
                    failing = true;
                }
            }
            Duration::from_secs(service.config.refresh_secs)
        } else {
            dirty |= runtime.replica.clear();
            Duration::from_secs(30)
        };
        drop(snapshot);
        if dirty {
            match handle.reload().await {
                Ok(_) => dirty = false,
                Err(error) => {
                    tracing::warn!(reason = %error, "replica: applying the stream list failed; retrying");
                }
            }
        }
        seen = seen.max(runtime.config.load().generation);
        // Poll the configuration generation instead of sharing the reload `Notify`: that
        // wakes a single waiter, and the relay supervisor must never lose it to us.
        let waited = tokio::time::Instant::now();
        loop {
            tokio::select! {
                biased;
                _ = runtime.shutdown.cancelled() => return Ok(()),
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            let generation = runtime.config.load().generation;
            if generation != seen {
                // A reload we did not cause (SIGHUP) may have changed [replica].
                seen = generation;
                break;
            }
            if waited.elapsed() >= delay {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(extra: &str) -> Result<Config, Error> {
        Ok(toml::from_str(&format!(
            "[replica]\nprimary='https://radio.example.com'\nsecret='x'\n[[mount]]\npath='/own.mp3'\nsecret='0123456789abcdef'\n{extra}"
        ))?)
    }
    fn paths(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|p| (*p).to_owned()).collect()
    }
    #[test]
    fn followed_streams_become_mounts_and_relays_without_clobbering_configured_ones()
    -> Result<(), Error> {
        let state = State::default();
        assert!(state.set(&paths(&["/a.mp3", "/b.mp3", "/own.mp3"])));
        assert!(!state.set(&paths(&["/a.mp3", "/b.mp3", "/own.mp3"])));
        let mut loaded = config("")?;
        state.apply(&mut loaded);
        // The configured /own.mp3 wins; the others arrive with on-demand relays.
        assert_eq!(loaded.mounts.len(), 3);
        assert_eq!(loaded.relays.len(), 2);
        assert!(loaded.relays.iter().all(|r| r.on_demand));
        assert_eq!(
            loaded.relays[0].url.as_deref(),
            Some("https://radio.example.com/a.mp3")
        );
        loaded.validate()?;
        // Secrets stay stable while a stream stays in the list, and go when it leaves.
        let first = state.streams.lock().map_err(|_| Error::StateUnavailable)?["/a.mp3"].clone();
        assert!(state.set(&paths(&["/a.mp3"])));
        assert_eq!(
            state.streams.lock().map_err(|_| Error::StateUnavailable)?["/a.mp3"],
            first
        );
        assert!(!state.contains("/b.mp3"));
        Ok(())
    }
    #[test]
    fn limits_trim_the_followed_set_instead_of_failing_the_reload() -> Result<(), Error> {
        let state = State::default();
        state.set(&paths(&["/a.mp3", "/b.mp3", "/c.mp3", "/d.mp3"]));
        let mut loaded = config("[limits]\nrelay_allocation_budget=4194304\n")?;
        if let Some(replica) = loaded.replica.as_mut() {
            replica.max_streams = 10;
        }
        state.apply(&mut loaded);
        // 4 MiB funds two relays.
        assert_eq!(loaded.relays.len(), 2);
        loaded.validate()?;
        let mut capped = config("")?;
        if let Some(replica) = capped.replica.as_mut() {
            replica.max_streams = 1;
        }
        state.apply(&mut capped);
        assert_eq!(capped.relays.len(), 1);
        Ok(())
    }
    #[test]
    fn peers_take_turns_and_only_carry_what_they_announced() {
        let peers = Peers::default();
        assert!(peers.pick("/a.mp3").is_none());
        peers.record(
            "https://eu.example.com".into(),
            paths(&["/a.mp3", "/b.mp3"]),
            30,
        );
        peers.record("https://us.example.com".into(), paths(&["/a.mp3"]), 30);
        let first = peers.pick("/a.mp3");
        let second = peers.pick("/a.mp3");
        assert!(first.is_some() && second.is_some() && first != second);
        assert_eq!(
            peers.pick("/b.mp3").as_deref(),
            Some("https://eu.example.com")
        );
        assert!(peers.pick("/c.mp3").is_none());
    }
    #[test]
    fn replica_settings_are_validated() {
        for text in [
            "primary='https://radio.example.com/live'\nsecret='x'",
            "primary='https://radio.example.com'\nsecret='x'\nrefresh_secs=1",
            "primary='https://radio.example.com'\nsecret='x'\nmax_streams=0",
            "primary='https://radio.example.com'",
            "primary='https://radio.example.com'\nsecret='x'\nonly=['/api/x']",
            "primary='ftp://radio.example.com'\nsecret='x'",
            "primary='https://radio.example.com'\nsecret='x'\npublic_url='https://eu.example.com/live'",
        ] {
            let parsed: Result<ReplicaConfig, _> = toml::from_str(text);
            assert!(parsed.is_ok_and(|c| c.validate().is_err()), "{text}");
        }
        let fine: Result<ReplicaConfig, _> =
            toml::from_str("primary='https://radio.example.com:8443'\nsecret='x'");
        assert!(fine.is_ok_and(|c| c.validate().is_ok()));
    }
}
