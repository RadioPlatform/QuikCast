//! Native management transport. Domain components own snapshots and lifecycle controls.
use crate::{
    client::ConnectionInfo,
    error::Error,
    protocol::{Framing, Head, StationMetadata},
    server::{HttpBody, Runtime, finite},
};
use http::{Method, Response, StatusCode};
use serde::Serialize;
use std::{
    sync::atomic::Ordering,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
#[derive(Serialize)]
pub(crate) struct TrackInfo {
    pub revision: u64,
    pub title: String,
}
#[derive(Serialize)]
pub(crate) struct SourceInfo {
    pub generation: u64,
    pub connected_at: u64,
    pub age_ms: u64,
    pub connected_since: Option<String>,
    pub generation_age_ms: Option<u64>,
    pub ring: crate::ring::RingInfo,
    pub connection: ConnectionInfo,
    pub content_type: &'static str,
    pub format: &'static str,
    pub codec: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bits_per_sample: Option<u8>,
    pub source_metadata: StationMetadata,
    pub track: TrackInfo,
    pub bytes_received: u64,
    pub state: &'static str,
}
#[derive(Serialize)]
pub(crate) struct MountInfo {
    pub path: String,
    pub dynamic: bool,
    pub fallback: Option<String>,
    pub access: crate::access::PolicyInfo,
    pub source_access: crate::source_access::SourcePolicyInfo,
    pub listener_auth: crate::listener_auth::Info,
    pub source: Option<SourceInfo>,
    pub active_listeners: usize,
    pub listener_limit: Option<usize>,
    pub effective_listener_limit: usize,
    pub remaining_listener_capacity: usize,
    pub source_generations_started_total: u64,
    pub listeners_accepted_total: u64,
    pub listeners_accepted_current_generation: u64,
    pub last_source_disconnect_reason: Option<&'static str>,
    pub source_disconnects_total: std::collections::BTreeMap<&'static str, u64>,
    pub listener_disconnects_total: std::collections::BTreeMap<&'static str, u64>,
    pub slow_consumer_disconnects_total: u64,
    pub relay: Option<crate::relay::RelayInfo>,
    pub bytes_ingested: u64,
    pub bytes_served: u64,
    pub state: &'static str,
}
#[derive(Serialize)]
pub(crate) struct ListenerInfo {
    pub id: String,
    /// Icecast's listener id, when an authentication URL was given one.
    #[serde(skip)]
    pub(crate) client: Option<u64>,
    pub mount: String,
    pub requested_mount: String,
    pub serving_mount: String,
    pub generation: u64,
    pub connected_at: u64,
    pub connected_since: String,
    pub duration_ms: u64,
    pub connection: ConnectionInfo,
    pub bytes_sent: u64,
    pub icy_metadata: bool,
    pub state: &'static str,
}
#[derive(Serialize)]
pub(crate) struct ListenerPage {
    pub items: Vec<ListenerInfo>,
    pub next_after: Option<String>,
}
#[derive(Serialize)]
struct ServerInfo {
    name: &'static str,
    version: &'static str,
    started_at: u64,
    uptime_ms: u64,
    state: &'static str,
    drain_started_at: Option<u64>,
    drain_age_ms: Option<u64>,
    access: crate::access::PolicyInfo,
    geoip_loaded: bool,
    mount_access_enabled: bool,
    config_generation: u64,
    config_committed_at: u64,
    hls_listener_auth: std::collections::BTreeMap<String, crate::listener_auth::Info>,
    capabilities: Vec<&'static str>,
    limits: AdmissionLimits,
}
#[derive(Serialize)]
struct AdmissionLimits {
    max_connections: usize,
    max_listeners: usize,
    max_handshakes: usize,
}
#[derive(Serialize)]
struct Stats {
    uptime_ms: u64,
    started_since: String,
    state: &'static str,
    source_disconnects_total: std::collections::BTreeMap<&'static str, u64>,
    listener_disconnects_total: std::collections::BTreeMap<&'static str, u64>,
    source_auth_denials_total: u64,
    source_acl_denials_total: u64,
    source_conflicts_total: u64,
    listener_acl_denials_total: u64,
    listener_signed_auth_denials_total: u64,
    hls_signed_auth_denials_total: u64,
    listener_body_bytes_sent_total: u64,
    listener_media_bytes_sent_total: u64,
    listener_icy_bytes_sent_total: u64,
    hls_ingest_bytes_total: u64,
    hls_body_bytes_sent_total: u64,
    hls_initializations_accepted_total: u64,
    hls_segments_accepted_total: u64,
    hls_publications_total: u64,
    hls_rejections_total: u64,
    hls_get_responses_total: u64,
    hls_head_responses_total: u64,
    hls_partial_responses_total: u64,
    hls_not_modified_responses_total: u64,
    hls_range_rejections_total: u64,
    configured_mounts: usize,
    active_mounts: u64,
    active_sources: u64,
    /// Mount listeners plus estimated directory HLS listeners.
    active_listeners: u64,
    /// Estimated directory HLS listeners alone (already part of `active_listeners`).
    active_hls_listeners: u64,
    active_connections: u64,
    active_handshakes: u64,
    source_connections_total: u64,
    listener_connections_total: u64,
    fallback_listener_admissions_total: u64,
    bytes_ingested_total: u64,
    bytes_served_total: u64,
    slow_consumer_disconnects: u64,
    authentication_failures: u64,
    rejected_connections: u64,
    drain_rejections: u64,
    relays: RelaySummary,
    hls: crate::hls::OperationalSummary,
    hls_requests: u64,
    hls_segments_served: u64,
    hls_publication_conflicts: u64,
    hls_active_uploads: u64,
}
#[derive(Default, Serialize)]
struct RelaySummary {
    configured: usize,
    connecting: usize,
    connected: usize,
    backoff: usize,
    stopped: usize,
    failovers_total: u64,
    upstream_failures_total: u64,
    cycles_exhausted_total: u64,
    attempts_total: u64,
    connections_total: u64,
    reconnects_total: u64,
    failures_total: u64,
    response_body_bytes_total: u64,
    audio_bytes_total: u64,
    metadata_rejections_total: u64,
    allocation_reservation_bytes: usize,
}
#[derive(Serialize)]
struct ErrorBody {
    error: ErrorInfo,
}
#[derive(Serialize)]
struct ErrorInfo {
    code: &'static str,
    message: &'static str,
}
fn json<T: Serialize>(status: StatusCode, data: &T) -> Response<HttpBody> {
    let bytes = match serde_json::to_vec(data) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::error!(%error,"management response serialization failed");
            return failure(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Internal error",
            );
        }
    };
    let mut response = finite(status, bytes);
    response.headers_mut().insert(
        "content-type",
        http::HeaderValue::from_static("application/json"),
    );
    response
        .headers_mut()
        .insert("cache-control", http::HeaderValue::from_static("no-store"));
    response
}
fn failure(status: StatusCode, code: &'static str, message: &'static str) -> Response<HttpBody> {
    let mut response = json(
        status,
        &ErrorBody {
            error: ErrorInfo { code, message },
        },
    );
    if status == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            "www-authenticate",
            http::HeaderValue::from_static("Bearer realm=\"Quikcast management\""),
        );
    }
    response
}
pub(crate) fn domain_error(error: Error) -> Response<HttpBody> {
    let (code, message) = match error {
        Error::NotFound => ("hls_not_found", "HLS resource not found"),
        Error::MalformedRequest => ("invalid_request", "Invalid request"),
        Error::ServerDraining => ("server_draining", "Server draining"),
        Error::HlsConflict | Error::RelayConflict => ("conflict", "Resource changed"),
        _ => {
            tracing::error!(%error,"management domain operation failed");
            ("internal_error", "Internal error")
        }
    };
    failure(error.status(), code, message)
}
fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Failed management authentications tolerated per client within [`THROTTLE_WINDOW`].
const THROTTLE_FAILURES: u32 = 10;
const THROTTLE_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
const THROTTLE_ENTRIES: usize = 4096;

/// A client address and what it was signing in to.
type LoginKey = (std::net::IpAddr, Box<str>);

/// Per-client failed-authentication limiter. A `scope` keeps separate budgets for one
/// client, so a wrong password for one mount does not lock it out of another.
/// IPv6 clients share one budget per /64. Bounded; once the table is full of
/// live entries, unseen clients are not tracked (fail open) rather than evicting
/// an attacker's record.
#[derive(Default)]
pub(crate) struct AuthThrottle {
    clients: std::sync::Mutex<std::collections::HashMap<LoginKey, (std::time::Instant, u32)>>,
}
impl AuthThrottle {
    /// The address a limit applies to: one IPv4 address, or an IPv6 /64.
    pub(crate) fn client(ip: std::net::IpAddr) -> std::net::IpAddr {
        match crate::client::canonical_ip(ip) {
            std::net::IpAddr::V6(v6) => {
                std::net::IpAddr::V6((u128::from(v6) & (u128::MAX << 64)).into())
            }
            v4 => v4,
        }
    }
    /// Seconds until the client may try again, when it is locked out.
    pub(crate) fn locked_out(
        &self,
        ip: std::net::IpAddr,
        scope: &str,
        now: std::time::Instant,
    ) -> Option<u64> {
        let clients = self.clients.lock().ok()?;
        let (start, failures) = clients.get(&(Self::client(ip), scope.into()))?;
        let elapsed = now.saturating_duration_since(*start);
        (*failures >= THROTTLE_FAILURES && elapsed < THROTTLE_WINDOW)
            .then(|| (THROTTLE_WINDOW - elapsed).as_secs() + 1)
    }
    pub(crate) fn record_failure(
        &self,
        ip: std::net::IpAddr,
        scope: &str,
        now: std::time::Instant,
    ) {
        let Ok(mut clients) = self.clients.lock() else {
            return;
        };
        if clients.len() >= THROTTLE_ENTRIES {
            clients.retain(|_, (start, _)| now.saturating_duration_since(*start) < THROTTLE_WINDOW);
        }
        let key = (Self::client(ip), scope.into());
        if clients.len() >= THROTTLE_ENTRIES && !clients.contains_key(&key) {
            return;
        }
        let entry = clients.entry(key).or_insert((now, 0));
        if now.saturating_duration_since(entry.0) >= THROTTLE_WINDOW {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(1);
    }
    pub(crate) fn record_success(&self, ip: std::net::IpAddr, scope: &str) {
        if let Ok(mut clients) = self.clients.lock() {
            clients.remove(&(Self::client(ip), scope.into()));
        }
    }
    /// Check one HTTP Basic login on the public listener. A client that is locked out is
    /// refused even with the right password, so it cannot go on guessing.
    pub(crate) fn login(
        &self,
        scope: &str,
        head: &Head,
        config: &crate::reload::Snapshot,
        credential: &crate::auth::Credential,
    ) -> Result<(), Error> {
        let now = std::time::Instant::now();
        let client = head
            .connection
            .client_ip
            .or(head.connection.remote_address.map(|a| a.ip()))
            .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
        let exempt = config
            .management_remote
            .as_ref()
            .is_some_and(|remote| remote.throttle_exempt(&head.connection, client));
        if !exempt && let Some(retry) = self.locked_out(client, scope, now) {
            return Err(Error::TooManyFailures(retry));
        }
        if !credential.accepts(head.headers.get("authorization")) {
            if !exempt {
                self.record_failure(client, scope, now);
            }
            return Err(Error::Unauthorized);
        }
        self.record_success(client, scope);
        Ok(())
    }
}

pub(crate) fn route(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Response<HttpBody> {
    let throttled_client = config.management_remote.as_ref().map(|_| {
        head.connection
            .client_ip
            .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
    });
    let exempt = throttled_client.is_some_and(|ip| {
        config
            .management_remote
            .as_ref()
            .is_some_and(|remote| remote.throttle_exempt(&head.connection, ip))
    });
    if let Some(ip) = throttled_client
        && !exempt
        && let Some(retry) = runtime
            .admin_failures
            .locked_out(ip, "", std::time::Instant::now())
    {
        runtime.metrics.rejected(&Error::Unauthorized);
        let mut response = failure(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_failures",
            "Too many failed authentication attempts",
        );
        if let Ok(value) = http::HeaderValue::from_str(&retry.to_string()) {
            response.headers_mut().insert("retry-after", value);
        }
        return response;
    }
    if config
        .management
        .as_ref()
        .is_none_or(|auth| !auth.accepts(&head.headers))
    {
        if let Some(ip) = throttled_client
            && !exempt
        {
            runtime
                .admin_failures
                .record_failure(ip, "", std::time::Instant::now());
        }
        runtime.metrics.rejected(&Error::Unauthorized);
        return failure(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication required",
        );
    }
    if let Some(ip) = throttled_client {
        runtime.admin_failures.record_success(ip, "");
    }
    if !matches!(head.framing, Framing::Raw | Framing::Length(0)) || head.expect {
        return failure(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Management requests must have no body",
        );
    }
    dispatch(head, runtime, config).unwrap_or_else(domain_error)
}
fn bad() -> Response<HttpBody> {
    failure(
        StatusCode::BAD_REQUEST,
        "invalid_request",
        "Invalid request",
    )
}
fn missing_mount() -> Response<HttpBody> {
    failure(StatusCode::NOT_FOUND, "mount_not_found", "Mount not found")
}
fn no_listener() -> Response<HttpBody> {
    failure(
        StatusCode::NOT_FOUND,
        "listener_not_found",
        "Listener not found",
    )
}
fn no_source() -> Response<HttpBody> {
    failure(
        StatusCode::CONFLICT,
        "source_not_connected",
        "Source not connected",
    )
}
fn method(allow: &'static str) -> Response<HttpBody> {
    let mut r = failure(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Method not allowed",
    );
    r.headers_mut()
        .insert("allow", http::HeaderValue::from_static(allow));
    r
}
fn accepted_disconnect() -> Response<HttpBody> {
    let mut response = finite(StatusCode::NO_CONTENT, Vec::new());
    response.headers_mut().remove("content-type");
    response
        .headers_mut()
        .insert("cache-control", http::HeaderValue::from_static("no-store"));
    response
}
pub(crate) fn dispatch(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Result<Response<HttpBody>, Error> {
    let Some(params) = crate::protocol::form_query(&head.query, 4).ok() else {
        return Ok(if head.path == "/api/listeners" {
            failure(
                StatusCode::BAD_REQUEST,
                "invalid_pagination",
                "Invalid listener pagination",
            )
        } else {
            bad()
        });
    };
    if head.path == "/api/server/drain" {
        if head.method != Method::POST {
            return Ok(method("POST"));
        }
        if !params.is_empty() {
            return Ok(bad());
        }
        runtime.lifecycle.drain();
        return server_endpoint(runtime, config);
    }
    if head.path == "/api/bans" {
        return ban_endpoint(head, runtime, &params);
    }
    if head.path == "/api/revocations" {
        return revocation_endpoint(head, runtime, &params);
    }
    if head.path == "/api/rules" {
        if head.method != Method::GET {
            return Ok(method("GET"));
        }
        if !params.is_empty() {
            return Ok(bad());
        }
        return Ok(json(StatusCode::OK, &rules_info(config)));
    }
    if head.path == "/api/relays" || head.path.starts_with("/api/relays/") {
        return relay_endpoint(head, runtime, config, &params);
    }
    match head.path.as_str() {
        "/api/server" | "/api/stats" | "/api/mounts" => {
            if head.method != Method::GET {
                return Ok(method("GET"));
            }
            if !params.is_empty() {
                return Ok(bad());
            }
            return match head.path.as_str() {
                "/api/server" => server_endpoint(runtime, config),
                "/api/stats" => stats_endpoint(runtime, config),
                _ => {
                    let mut mounts: Vec<_> = runtime
                        .all_mounts()?
                        .iter()
                        .map(|m| mount_snapshot(m, config))
                        .collect::<Result<_, _>>()?;
                    mounts.sort_by(|a, b| a.path.cmp(&b.path));
                    Ok(json(StatusCode::OK, &mounts))
                }
            };
        }
        "/api/listeners" => return listener_listing(head, runtime, &params),
        "/api/history" => return history_endpoint(head, runtime, &params),
        "/api/events" => return events_endpoint(head, runtime, &params),
        _ => {}
    }
    if let Some(path) = head.path.strip_prefix("/api/mounts")
        && path.starts_with('/')
    {
        if head.method != Method::GET {
            return Ok(method("GET"));
        }
        if !params.is_empty() {
            return Ok(bad());
        }
        return Ok(match runtime.mount(path)? {
            Some(m) => json(StatusCode::OK, &mount_snapshot(&m, config)?),
            None => missing_mount(),
        });
    }
    if let Some(path) = head.path.strip_prefix("/api/sources")
        && path.starts_with('/')
    {
        return source_endpoint(head, runtime, config, &params, path);
    }
    if let Some(id) = head.path.strip_prefix("/api/listeners/") {
        return listener_endpoint(head, runtime, &params, id);
    }
    if head.path == "/api/hls" || head.path.starts_with("/api/hls/") {
        return hls_endpoint(head, runtime, config, &params);
    }
    Ok(failure(
        StatusCode::NOT_FOUND,
        "endpoint_not_found",
        "Endpoint not found",
    ))
}
fn server_endpoint(
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Result<Response<HttpBody>, Error> {
    let uptime = runtime.started.elapsed().as_millis() as u64;
    let drain = runtime.lifecycle.info();

    let mut capabilities = vec![
        "mp3",
        "aac-adts",
        "ogg-vorbis",
        "ogg-opus",
        "ogg-flac",
        "flac",
        "icy",
        "management",
        "fallback-mounts",
        "listener-access-control",
        "source-ip-access-control",
        "atomic-config-reload",
        "listener-signed-url-auth",
        "listener-history",
        "listener-events",
        "listener-bans",
        "listener-link-revocation",
        "listener-asn-access-control",
        "listener-per-ip-limit",
        "rules-file",
    ];
    if !config.relays.is_empty() {
        capabilities.push("continuous-relays");
    }
    if runtime.hls().is_some() {
        capabilities.extend([
            "hls-signed-url-auth",
            "hls-mpeg-ts",
            "hls-mpeg-ts-aac",
            "hls-packed-aac",
            "hls-packed-mp3",
            "hls-fmp4-aac",
            "hls-fmp4-flac",
        ]);
    }
    Ok(json(
        StatusCode::OK,
        &ServerInfo {
            name: "Quikcast",
            version: env!("CARGO_PKG_VERSION"),
            started_at: runtime.started_at,
            uptime_ms: uptime,
            state: if runtime.shutdown.is_cancelled() {
                "shutting_down"
            } else if drain.is_some() {
                "draining"
            } else {
                "accepting"
            },
            drain_started_at: drain.map(|d| d.started_at),
            drain_age_ms: drain.map(|d| d.age_ms),
            access: config.access.global.info(),
            geoip_loaded: config.access.geoip_loaded(),
            mount_access_enabled: config.mounts.values().any(|m| m.access.enabled()),
            config_generation: config.generation,
            config_committed_at: config.committed_at,
            hls_listener_auth: config
                .hls_listener_auth
                .iter()
                .map(|(path, policy)| (path.clone(), policy.info()))
                .collect(),
            capabilities,
            limits: AdmissionLimits {
                max_connections: runtime.limits.max_connections,
                max_listeners: runtime.limits.max_listeners,
                max_handshakes: runtime.limits.max_handshakes,
            },
        },
    ))
}
fn stats_endpoint(
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Result<Response<HttpBody>, Error> {
    let uptime = runtime.started.elapsed().as_millis() as u64;
    let get = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);

    let m = &runtime.metrics;
    let live_hls = runtime.hls();
    let hls_listeners = live_hls
        .as_ref()
        .map_or(0, |h| h.directory_active_sessions() as u64);
    let hls = live_hls
        .as_ref()
        .map(|h| h.operational_summary())
        .transpose()?
        .unwrap_or_default();
    let mut relays = RelaySummary {
        configured: config.relays.len(),
        failovers_total: get(&m.relay_failovers),
        upstream_failures_total: get(&m.relay_upstream_failures),
        cycles_exhausted_total: get(&m.relay_cycles_exhausted),
        attempts_total: get(&m.relay_attempts),
        connections_total: get(&m.relay_connections),
        reconnects_total: get(&m.relay_reconnects),
        failures_total: get(&m.relay_failures),
        response_body_bytes_total: get(&m.relay_body_bytes),
        audio_bytes_total: get(&m.relay_audio_bytes),
        metadata_rejections_total: get(&m.relay_metadata_rejections),
        allocation_reservation_bytes: config.relays.len()
            * crate::relay::config::WORKER_RESERVATION,
        ..RelaySummary::default()
    };
    for relay in config.relays.values() {
        match relay.snapshot()?.state {
            "connecting" => relays.connecting += 1,
            "connected" => relays.connected += 1,
            "backoff" => relays.backoff += 1,
            _ => relays.stopped += 1,
        }
    }
    Ok(json(
        StatusCode::OK,
        &Stats {
            uptime_ms: uptime,
            started_since: crate::observability::timestamp(runtime.started_at),
            state: if runtime.shutdown.is_cancelled() {
                "shutting_down"
            } else if runtime.lifecycle.is_draining() {
                "draining"
            } else {
                "accepting"
            },
            source_disconnects_total: m.disconnect_totals(true),
            listener_disconnects_total: m.disconnect_totals(false),
            source_auth_denials_total: get(&m.source_auth_denials),
            source_acl_denials_total: get(&m.source_access_denied_ip),
            source_conflicts_total: get(&m.source_conflicts),
            listener_acl_denials_total: get(&m.listener_access_denied_ip)
                .saturating_add(get(&m.listener_access_denied_geo))
                .saturating_add(get(&m.listener_access_denied_user_agent)),
            listener_signed_auth_denials_total: get(&m.listener_signed_auth_denied),
            hls_signed_auth_denials_total: get(&m.hls_signed_auth_denied),
            listener_body_bytes_sent_total: get(&m.bytes_served),
            listener_media_bytes_sent_total: get(&m.audio_bytes_served),
            listener_icy_bytes_sent_total: get(&m.icy_bytes_served),
            hls_ingest_bytes_total: get(&m.hls_ingest_bytes),
            hls_body_bytes_sent_total: get(&m.hls_bytes_served),
            hls_initializations_accepted_total: get(&m.hls_initializations),
            hls_segments_accepted_total: get(&m.hls_segments),
            hls_publications_total: get(&m.hls_publications),
            hls_rejections_total: get(&m.hls_rejections),
            hls_get_responses_total: get(&m.hls_get_responses),
            hls_head_responses_total: get(&m.hls_head_responses),
            hls_partial_responses_total: get(&m.hls_partial_responses),
            hls_not_modified_responses_total: get(&m.hls_not_modified_responses),
            hls_range_rejections_total: get(&m.hls_range_rejections),
            configured_mounts: runtime.mounts().len(),
            active_mounts: get(&m.active_sources),
            active_sources: get(&m.active_sources),
            active_listeners: get(&m.active_listeners).saturating_add(hls_listeners),
            active_hls_listeners: hls_listeners,
            active_connections: get(&m.active_connections),
            active_handshakes: get(&m.active_handshakes),
            source_connections_total: get(&m.source_connections),
            listener_connections_total: get(&m.listeners_connected),
            fallback_listener_admissions_total: get(&m.fallback_listener_admissions),
            bytes_ingested_total: get(&m.bytes_ingested),
            bytes_served_total: get(&m.bytes_served).saturating_add(get(&m.hls_bytes_served)),
            slow_consumer_disconnects: m.slow_consumers(),
            authentication_failures: get(&m.authentication_failures),
            rejected_connections: get(&m.admission_rejections),
            drain_rejections: get(&m.drain_rejections),
            relays,
            hls,
            hls_requests: get(&m.hls_requests),
            hls_segments_served: get(&m.hls_segments_served),
            hls_publication_conflicts: get(&m.hls_conflicts),
            hls_active_uploads: get(&m.hls_active_uploads),
        },
    ))
}
#[derive(Serialize)]
struct HistoryMinute {
    start_ms: u64,
    peak_listeners: u32,
    listener_starts: u32,
}
#[derive(Serialize)]
struct HistoryHour {
    start_ms: u64,
    unique_listeners_estimate: u64,
}
#[derive(Serialize)]
struct HistoryResponse {
    mount: Option<String>,
    window_minutes: usize,
    retention_minutes: usize,
    peak_listeners_24h: u32,
    listener_starts_24h: u64,
    unique_listeners_estimate_24h: u64,
    minutes: Vec<HistoryMinute>,
    hours: Vec<HistoryHour>,
}
/// Volatile listener history: server-wide, or for one mount with `mount=`.
/// `GET /api/events`: Server-Sent Events for listener and source changes. The cursor is
/// `?after=N` or `Last-Event-ID` (`EPOCH:N`); `?epoch=` pairs with a bare `after`.
fn events_endpoint(
    head: &Head,
    runtime: &Runtime,
    params: &[(String, String)],
) -> Result<Response<HttpBody>, Error> {
    use crate::events::Start;
    if head.method != Method::GET {
        return Ok(method("GET"));
    }
    if params
        .iter()
        .any(|(k, _)| !matches!(k.as_str(), "after" | "epoch"))
    {
        return Ok(bad());
    }
    let value = |key| {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let mut after = None;
    let mut epoch = value("epoch");
    if let Some(v) = value("after") {
        match v.parse::<u64>() {
            Ok(n) => after = Some(n),
            Err(_) => return Ok(bad()),
        }
    } else if let Some(raw) = head.headers.get("last-event-id") {
        // A malformed id is not an error: browsers resend whatever the server last sent.
        if let Some((e, n)) = raw.to_str().ok().and_then(|v| v.split_once(':'))
            && let Ok(n) = n.parse::<u64>()
        {
            after = Some(n);
            epoch = Some(e);
        }
    }
    let events = &runtime.metrics.events;
    let start = match after {
        None => Start::Reset("no_cursor"),
        Some(_) if epoch.is_some_and(|e| e != events.epoch()) => Start::Reset("epoch_changed"),
        Some(n) => Start::After(n),
    };
    let body = crate::events::stream(
        runtime.metrics.events.clone(),
        runtime.shutdown.clone(),
        start,
        crate::events::KEEPALIVE,
    );
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        "content-type",
        http::HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert("cache-control", http::HeaderValue::from_static("no-store"));
    headers.insert("x-accel-buffering", http::HeaderValue::from_static("no"));
    headers.insert("server", http::HeaderValue::from_static("Quikcast"));
    Ok(response)
}
fn history_endpoint(
    head: &Head,
    runtime: &Runtime,
    params: &[(String, String)],
) -> Result<Response<HttpBody>, Error> {
    if head.method != Method::GET {
        return Ok(method("GET"));
    }
    if params
        .iter()
        .any(|(k, _)| !matches!(k.as_str(), "mount" | "minutes"))
    {
        return Ok(bad());
    }
    let value = |key| {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let minutes = match value("minutes") {
        None => 60,
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (1..=crate::history::MINUTES).contains(&n) => n,
            _ => return Ok(bad()),
        },
    };
    let mount = value("mount");
    let snapshot = match mount {
        Some(path) => match runtime.mount(path)? {
            Some(mount) => mount.history.snapshot(minutes),
            None => return Ok(missing_mount()),
        },
        None => runtime.metrics.history.snapshot(minutes),
    };
    Ok(json(
        StatusCode::OK,
        &HistoryResponse {
            mount: mount.map(str::to_owned),
            window_minutes: minutes,
            retention_minutes: crate::history::MINUTES,
            peak_listeners_24h: snapshot.peak_24h,
            listener_starts_24h: snapshot.starts_24h,
            unique_listeners_estimate_24h: snapshot.unique_estimate_24h,
            minutes: snapshot
                .minutes
                .into_iter()
                .map(|m| HistoryMinute {
                    start_ms: m.start_ms,
                    peak_listeners: m.peak,
                    listener_starts: m.starts,
                })
                .collect(),
            hours: snapshot
                .hours
                .into_iter()
                .map(|h| HistoryHour {
                    start_ms: h.start_ms,
                    unique_listeners_estimate: h.unique_estimate,
                })
                .collect(),
        },
    ))
}
fn listener_listing(
    head: &Head,
    runtime: &Runtime,
    params: &[(String, String)],
) -> Result<Response<HttpBody>, Error> {
    if head.method != Method::GET {
        return Ok(method("GET"));
    }
    let invalid = || {
        failure(
            StatusCode::BAD_REQUEST,
            "invalid_pagination",
            "Invalid listener pagination",
        )
    };
    if params
        .iter()
        .any(|(k, _)| !matches!(k.as_str(), "mount" | "limit" | "after"))
    {
        return Ok(invalid());
    }
    let value = |key| {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let Some(path) = value("mount") else {
        return Ok(invalid());
    };
    let Some(mount) = runtime.mount(path)? else {
        return Ok(missing_mount());
    };
    let limit = match value("limit") {
        None => 100,
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (1..=200).contains(&n) => n,
            _ => return Ok(invalid()),
        },
    };
    let after = value("after");
    if after.is_some_and(|id| !valid_id(id)) {
        return Ok(invalid());
    }
    Ok(json(StatusCode::OK, &mount.listener_page(after, limit)?))
}
fn source_endpoint(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
    params: &[(String, String)],
    path: &str,
) -> Result<Response<HttpBody>, Error> {
    if head.method != Method::GET && head.method != Method::DELETE {
        return Ok(method("GET, DELETE"));
    }
    let Some(mount) = runtime.mount(path)? else {
        return Ok(missing_mount());
    };
    if head.method == Method::GET {
        if !params.is_empty() {
            return Ok(bad());
        }
        return Ok(json(StatusCode::OK, &mount.snapshot()?.source));
    }
    if params.iter().any(|(k, _)| k != "generation") {
        return Ok(bad());
    }
    let expected = match params.first() {
        Some((_, v)) => match v.parse::<u64>() {
            Ok(g) => Some(g),
            Err(_) => return Ok(bad()),
        },
        None => None,
    };
    let Some(target) = mount.source_target()? else {
        return Ok(no_source());
    };
    let cancelled = if expected.is_some_and(|g| g != target.id) {
        false
    } else if let Some(relay) = config.relays.get(path) {
        relay.disconnect_source(&mount, &target)?
    } else {
        mount.disconnect_source(&target)?
    };
    if !cancelled {
        return Ok(failure(
            StatusCode::CONFLICT,
            "conflict",
            "Source generation changed",
        ));
    }
    Ok(accepted_disconnect())
}
fn listener_endpoint(
    head: &Head,
    runtime: &Runtime,
    params: &[(String, String)],
    id: &str,
) -> Result<Response<HttpBody>, Error> {
    if !valid_id(id) {
        return Ok(no_listener());
    }
    if !params.is_empty() {
        return Ok(bad());
    }
    if head.method == Method::GET {
        for mount in runtime.all_mounts()? {
            if let Some(info) = mount.listener_detail(id)? {
                return Ok(json(StatusCode::OK, &info));
            }
        }
        return Ok(no_listener());
    }
    if head.method == Method::DELETE {
        if crate::mounts::Mount::disconnect_listener_any(runtime.all_mounts()?, id)? {
            return Ok(accepted_disconnect());
        }
        return Ok(no_listener());
    }
    Ok(method("GET, DELETE"))
}
fn param<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}
fn invalid_field(code: &'static str, message: &'static str) -> Response<HttpBody> {
    failure(StatusCode::BAD_REQUEST, code, message)
}
#[derive(Serialize)]
struct BanList {
    items: Vec<crate::bans::BanInfo>,
}
#[derive(Serialize)]
struct BanCreated {
    ip: String,
    expires_in_seconds: u64,
    kicked_listeners: usize,
}
/// `GET` lists active bans, `POST ?ip=&ttl_seconds=&reason=&kick=` adds one and
/// `DELETE ?ip=` lifts it. `ip` is an address or CIDR range. Bans live in memory.
/// `GET /api/rules`: rules, their hits since the last load, and list state.
fn rules_info(config: &crate::reload::Snapshot) -> serde_json::Value {
    use std::sync::atomic::Ordering;
    let Some(rules) = &config.rules else {
        return serde_json::json!({ "enabled": false });
    };
    let scope_rules = |scope: &crate::rules::Scope, name: &str| {
        scope
            .rules
            .iter()
            .map(|rule| {
                serde_json::json!({
                    "name": rule.label.as_deref(),
                    "scope": name,
                    "action": rule.action.label(),
                    "line": rule.line,
                    "hits": rule.hits.load(Ordering::Relaxed),
                })
            })
            .collect::<Vec<_>>()
    };
    let mut listed = scope_rules(&rules.listener, "listener");
    listed.extend(scope_rules(&rules.source, "source"));
    let default = |scope: &crate::rules::Scope| if scope.default_allow { "allow" } else { "deny" };
    let lists: Vec<_> = rules
        .lists
        .iter()
        .map(|list| match &list.remote {
            Some(remote) => {
                let info = remote.info();
                serde_json::json!({
                    "name": list.name,
                    "source": info.source,
                    "entries": info.entries,
                    "loaded_at": info.loaded_at,
                    "changed_at": info.changed_at,
                    "last_error": info.last_error,
                })
            }
            None => serde_json::json!({
                "name": list.name,
                "source": list.source,
                "entries": list.local_entries,
                "loaded_at": rules.loaded_at,
                "changed_at": serde_json::Value::Null,
                "last_error": serde_json::Value::Null,
            }),
        })
        .collect();
    serde_json::json!({
        "enabled": true,
        "file": rules.display_name(),
        "loaded_at": rules.loaded_at,
        "listener_default": default(&rules.listener),
        "source_default": default(&rules.source),
        "rules": listed,
        "lists": lists,
    })
}

fn ban_endpoint(
    head: &Head,
    runtime: &Runtime,
    params: &[(String, String)],
) -> Result<Response<HttpBody>, Error> {
    let now = std::time::Instant::now();
    let allowed: &[&str] = match head.method {
        Method::GET => &[],
        Method::POST => &["ip", "ttl_seconds", "reason", "kick"],
        Method::DELETE => &["ip"],
        _ => return Ok(method("GET, POST, DELETE")),
    };
    if params
        .iter()
        .any(|(key, _)| !allowed.contains(&key.as_str()))
    {
        return Ok(bad());
    }
    if head.method == Method::GET {
        return Ok(json(
            StatusCode::OK,
            &BanList {
                items: runtime.bans.list(now),
            },
        ));
    }
    let Some(ip) = param(params, "ip") else {
        return Ok(invalid_field("invalid_ip", "ip is required"));
    };
    // Parse once so a malformed value is refused with a clear error.
    let Ok(network) = crate::client::Network::parse(ip) else {
        return Ok(invalid_field(
            "invalid_ip",
            "ip must be an address or CIDR range",
        ));
    };
    if head.method == Method::DELETE {
        return Ok(if runtime.bans.remove(ip, now) {
            accepted_disconnect()
        } else {
            failure(StatusCode::NOT_FOUND, "ban_not_found", "Ban not found")
        });
    }
    let ttl = match param(params, "ttl_seconds") {
        None => crate::bans::DEFAULT_BAN_SECONDS,
        Some(value) => match value.parse::<u64>() {
            Ok(seconds) if (1..=crate::bans::MAX_BAN_SECONDS).contains(&seconds) => seconds,
            _ => {
                return Ok(invalid_field(
                    "invalid_ttl",
                    "ttl_seconds must be 1..=2592000",
                ));
            }
        },
    };
    let reason = match param(params, "reason") {
        None | Some("") => None,
        Some(text)
            if text.len() <= crate::bans::MAX_REASON_BYTES
                && !text.chars().any(char::is_control) =>
        {
            Some(text.to_owned())
        }
        Some(_) => return Ok(invalid_field("invalid_reason", "reason is too long")),
    };
    let kick = match param(params, "kick") {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Ok(invalid_field("invalid_kick", "kick must be true or false")),
    };
    if let Err(error) =
        runtime
            .bans
            .add(ip, std::time::Duration::from_secs(ttl), reason.clone(), now)
    {
        return Ok(match error {
            Error::Configuration(_) => failure(
                StatusCode::INSUFFICIENT_STORAGE,
                "ban_list_full",
                "Ban list is full",
            ),
            other => return Err(other),
        });
    }
    let mut kicked = 0;
    if kick {
        for mount in runtime.all_mounts()? {
            kicked += mount.disconnect_listeners_from(&network);
        }
    }
    tracing::info!(ban=%ip, ttl_seconds=ttl, reason=reason.as_deref().unwrap_or(""), kicked_listeners=kicked, "listener ban added");
    Ok(json(
        StatusCode::CREATED,
        &BanCreated {
            ip: ip.to_owned(),
            expires_in_seconds: ttl,
            kicked_listeners: kicked,
        },
    ))
}
#[derive(Serialize)]
struct RevocationList {
    items: Vec<crate::bans::RevocationInfo>,
}
fn decode_signature(text: &str) -> Option<[u8; 32]> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    if text.len() != 43 {
        return None;
    }
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}
/// Longest a revocation is kept: a link's furthest expiry plus the largest clock skew.
const REVOCATION_SLACK_SECONDS: u64 = 60;
/// `POST ?sig=&expires=` stops one signed link from working before it expires,
/// without rotating the key. The entry disappears when the link would have expired.
fn revocation_endpoint(
    head: &Head,
    runtime: &Runtime,
    params: &[(String, String)],
) -> Result<Response<HttpBody>, Error> {
    let now = std::time::Instant::now();
    let allowed: &[&str] = match head.method {
        Method::GET => &[],
        Method::POST => &["sig", "expires"],
        Method::DELETE => &["sig"],
        _ => return Ok(method("GET, POST, DELETE")),
    };
    if params
        .iter()
        .any(|(key, _)| !allowed.contains(&key.as_str()))
    {
        return Ok(bad());
    }
    if head.method == Method::GET {
        return Ok(json(
            StatusCode::OK,
            &RevocationList {
                items: runtime.revocations.list(now),
            },
        ));
    }
    let Some(text) = param(params, "sig") else {
        return Ok(invalid_field("invalid_signature", "sig is required"));
    };
    let Some(signature) = decode_signature(text) else {
        return Ok(invalid_field(
            "invalid_signature",
            "sig must be a 43-character base64url signature",
        ));
    };
    if head.method == Method::DELETE {
        return Ok(if runtime.revocations.remove(&signature) {
            accepted_disconnect()
        } else {
            failure(
                StatusCode::NOT_FOUND,
                "revocation_not_found",
                "Revocation not found",
            )
        });
    }
    let unix_now = unix_ms() / 1000;
    let expires = param(params, "expires").and_then(|v| {
        (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            .then(|| v.parse::<u64>().ok())
            .flatten()
    });
    let Some(expires) = expires else {
        return Ok(invalid_field(
            "invalid_expires",
            "expires must be the link's Unix expiry in seconds",
        ));
    };
    let keep_until = expires.saturating_add(REVOCATION_SLACK_SECONDS);
    // A link that has already lapsed needs no entry; one far in the future is not a link this server accepts.
    if keep_until <= unix_now || expires > unix_now + 604_800 {
        return Ok(invalid_field(
            "invalid_expires",
            "expires must be in the future and within a week",
        ));
    }
    let until = now + std::time::Duration::from_secs(keep_until - unix_now);
    if let Err(error) = runtime
        .revocations
        .add(signature, text.to_owned(), until, now)
    {
        return Ok(match error {
            Error::Configuration(_) => failure(
                StatusCode::INSUFFICIENT_STORAGE,
                "revocation_list_full",
                "Revocation list is full",
            ),
            other => return Err(other),
        });
    }
    tracing::info!(expires, "signed link revoked");
    Ok(json(
        StatusCode::CREATED,
        &RevocationList {
            items: runtime.revocations.list(now),
        },
    ))
}
fn hls_endpoint(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
    params: &[(String, String)],
) -> Result<Response<HttpBody>, Error> {
    if head.method != Method::GET {
        return Ok(method("GET"));
    }
    if !params.is_empty() {
        return Ok(bad());
    }
    let Some(hls) = runtime.hls() else {
        return Ok(failure(
            StatusCode::NOT_FOUND,
            "hls_not_found",
            "HLS is disabled",
        ));
    };
    let path = head.path.strip_prefix("/api/hls/").unwrap_or("");
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        [""] => {
            let mut items = hls
                .operational_streams()?
                .iter()
                .map(serde_json::to_value)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Error::StateUnavailable)?;
            for info in hls.directory_streams() {
                items.push(serde_json::to_value(info).map_err(|_| Error::StateUnavailable)?);
            }
            items.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok(json(StatusCode::OK, &items))
        }
        [stream] => match hls.operational_stream(stream) {
            Err(Error::NotFound) => match hls.directory_stream(stream) {
                Some(info) => Ok(json(StatusCode::OK, &info)),
                None => Err(Error::NotFound),
            },
            other => Ok(json(StatusCode::OK, &other?)),
        },
        [stream, "listeners"] => {
            let mut sessions = hls.directory_sessions(stream).ok_or(Error::NotFound)?;
            for session in &mut sessions {
                session.country = config.access.country_code(session.ip);
            }
            Ok(json(StatusCode::OK, &sessions))
        }
        [stream, "renditions"] => Ok(json(StatusCode::OK, &hls.operational_renditions(stream)?)),
        [stream, "renditions", rendition] => Ok(json(
            StatusCode::OK,
            &hls.operational_rendition(stream, rendition)?,
        )),
        _ => Ok(failure(
            StatusCode::NOT_FOUND,
            "endpoint_not_found",
            "Endpoint not found",
        )),
    }
}

fn relay_endpoint(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
    params: &[(String, String)],
) -> Result<Response<HttpBody>, Error> {
    if head.path == "/api/relays" {
        if head.method != Method::GET {
            return Ok(method("GET"));
        }
        if !params.is_empty() {
            return Ok(bad());
        }
        let items: Vec<_> = config
            .relays
            .values()
            .map(|r| r.snapshot())
            .collect::<Result<_, _>>()?;
        return Ok(json(StatusCode::OK, &items));
    }
    let path = head
        .path
        .strip_prefix("/api/relays")
        .ok_or(Error::MalformedRequest)?;
    let Some(relay) = config.relays.get(path) else {
        return Ok(failure(
            StatusCode::NOT_FOUND,
            "relay_not_found",
            "Relay not found",
        ));
    };
    if head.method == Method::GET {
        if !params.is_empty() {
            return Ok(bad());
        }
        return Ok(json(StatusCode::OK, &relay.snapshot()?));
    }
    if head.method != Method::POST && head.method != Method::DELETE {
        return Ok(method("GET, POST, DELETE"));
    }
    if params.iter().any(|(k, _)| k != "revision") {
        return Ok(bad());
    }
    let expected = match params.first() {
        Some((_, s)) => match s.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return Ok(bad()),
        },
        None => None,
    };
    let info = relay.command(head.method == Method::POST, expected, runtime)?;
    tracing::info!(mount=%info.mount,revision=info.revision,desired_running=info.desired_running,"relay command accepted");
    Ok(json(StatusCode::ACCEPTED, &info))
}

fn mount_snapshot(
    mount: &crate::mounts::Mount,
    config: &crate::reload::Snapshot,
) -> Result<MountInfo, Error> {
    let mut info = mount.snapshot()?;
    if let Some(settings) = config.mounts.get(&mount.path) {
        info.listener_auth = settings.listener_auth.info();
        info.access = settings.access.info();
        info.source_access = settings.source_access.info();
        info.fallback = config.routes.fallback_of(&info.path);
    }
    info.relay = config
        .relays
        .get(&mount.path)
        .map(|r| r.snapshot())
        .transpose()?;
    Ok(info)
}

#[cfg(test)]
mod tests {
    fn route(head: &Head, runtime: &Runtime) -> Response<HttpBody> {
        super::route(head, runtime, &runtime.config.load())
    }
    use super::*;
    use crate::{
        config::{Config, ManagementConfig, MountConfig},
        protocol,
        server::Server,
    };
    use http_body_util::BodyExt;
    const TOKEN: &str = "management-test-token-0123456789abcdef";
    fn runtime() -> Result<std::sync::Arc<Runtime>, Error> {
        Ok(Server::new(Config {
            management: Some(ManagementConfig {
                token: Some(TOKEN.into()),
                token_file: None,
                ..Default::default()
            }),
            mounts: vec![MountConfig {
                path: "/nested/x.mp3".into(),
                fallback: None,
                username: "source".into(),
                secret: Some("source-test-secret-0123456789".into()),
                secret_file: None,
                listener_limit: Some(3),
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
        })?
        .runtime)
    }
    fn head(method: &str, path: &str, auth: &str) -> Result<Head, Error> {
        protocol::parse(
            format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n{auth}\r\n").as_bytes(),
        )
    }
    fn authorized(method: &str, path: &str) -> Result<Head, Error> {
        head(method, path, &format!("Authorization: Bearer {TOKEN}\r\n"))
    }
    async fn body(
        response: Response<HttpBody>,
    ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(
            &response.into_body().collect().await?.to_bytes(),
        )?)
    }
    #[tokio::test]
    async fn drain_endpoint_requires_auth_and_is_one_way_with_stable_start_time()
    -> Result<(), Box<dyn std::error::Error>> {
        let runtime = runtime()?;
        assert_eq!(
            route(&head("POST", "/api/server/drain", "")?, &runtime).status(),
            StatusCode::UNAUTHORIZED
        );
        assert!(!runtime.lifecycle.is_draining());
        assert_eq!(
            route(&authorized("GET", "/api/server/drain")?, &runtime).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            route(&authorized("POST", "/api/server/drain?force=1")?, &runtime).status(),
            StatusCode::BAD_REQUEST
        );
        let request = head(
            "POST",
            "/api/server/drain",
            &format!("Authorization: Bearer {TOKEN}\r\nContent-Length: 1\r\n"),
        )?;
        assert_eq!(route(&request, &runtime).status(), StatusCode::BAD_REQUEST);
        assert!(!runtime.lifecycle.is_draining());
        let initial = body(route(&authorized("GET", "/api/server")?, &runtime)).await?;
        assert_eq!(initial["state"], "accepting");
        assert!(initial["drain_started_at"].is_null());
        let first = body(route(&authorized("POST", "/api/server/drain")?, &runtime)).await?;
        assert_eq!(first["state"], "draining");
        assert!(first["drain_started_at"].is_u64());
        let second = body(route(&authorized("POST", "/api/server/drain")?, &runtime)).await?;
        assert_eq!(first["drain_started_at"], second["drain_started_at"]);
        for path in [
            "/api/server",
            "/api/stats",
            "/api/mounts",
            "/api/mounts/nested/x.mp3",
            "/api/sources/nested/x.mp3",
            "/api/listeners?mount=%2Fnested%2Fx.mp3",
        ] {
            assert_eq!(
                route(&authorized("GET", path)?, &runtime).status(),
                StatusCode::OK
            );
        }
        runtime.shutdown.cancel();
        assert_eq!(
            body(route(&authorized("GET", "/api/server")?, &runtime)).await?["state"],
            "shutting_down"
        );
        runtime.lifecycle.drain();
        assert_eq!(
            body(route(&authorized("GET", "/api/server")?, &runtime)).await?["state"],
            "shutting_down"
        );
        Ok(())
    }
    #[tokio::test]
    async fn history_endpoint_validates_parameters_and_reports_recorded_listeners()
    -> Result<(), Box<dyn std::error::Error>> {
        let runtime = runtime()?;
        assert_eq!(
            route(&head("GET", "/api/history", "")?, &runtime).status(),
            StatusCode::UNAUTHORIZED
        );
        for bad in [
            "/api/history?minutes=0",
            "/api/history?minutes=1441",
            "/api/history?minutes=x",
            "/api/history?other=1",
        ] {
            assert_eq!(
                route(&authorized("GET", bad)?, &runtime).status(),
                StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }
        assert_eq!(
            route(&authorized("POST", "/api/history")?, &runtime).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            route(
                &authorized("GET", "/api/history?mount=%2Fmissing")?,
                &runtime
            )
            .status(),
            StatusCode::NOT_FOUND
        );
        runtime.metrics.history.start(Some("203.0.113.9".parse()?));
        let report = body(route(
            &authorized("GET", "/api/history?minutes=5")?,
            &runtime,
        ))
        .await?;
        assert_eq!(report["window_minutes"], 5);
        assert_eq!(report["peak_listeners_24h"], 1);
        assert_eq!(report["listener_starts_24h"], 1);
        assert_eq!(report["unique_listeners_estimate_24h"], 1);
        assert!(report["mount"].is_null());
        assert!(report["minutes"].as_array().is_some_and(|m| !m.is_empty()));
        Ok(())
    }
    #[tokio::test]
    async fn management_authentication_and_error_contract() -> Result<(), Box<dyn std::error::Error>>
    {
        let runtime = runtime()?;
        for auth in [
            String::new(),
            "Authorization: Bearer invalid\r\n".into(),
            "Authorization: Basic invalid\r\n".into(),
            "Authorization: Bearer\r\n".into(),
            format!("Authorization: Bearer {}\r\n", "x".repeat(513)),
            format!("Authorization: Bearer {TOKEN} extra\r\n"),
        ] {
            let response = route(&head("GET", "/api/server", &auth)?, &runtime);
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(body(response).await?["error"]["code"], "unauthorized");
        }
        let response = route(&authorized("GET", "/api/server")?, &runtime);
        assert_eq!(response.status(), StatusCode::OK);
        let value = body(response).await?;
        assert_eq!(value["name"], "Quikcast");
        assert!(!value.to_string().contains(TOKEN));
        let response = route(&authorized("GET", "/api/mounts/missing")?, &runtime);
        assert_eq!(body(response).await?["error"]["code"], "mount_not_found");
        assert_eq!(
            route(&authorized("POST", "/api/server")?, &runtime).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            route(&authorized("GET", "/api/server?bad=1")?, &runtime).status(),
            StatusCode::BAD_REQUEST
        );
        Ok(())
    }
    #[test]
    fn throttle_locks_out_after_ten_failures_and_expires() {
        let throttle = AuthThrottle::default();
        let ip: std::net::IpAddr = "192.0.2.7".parse().unwrap_or([0, 0, 0, 0].into());
        let other: std::net::IpAddr = "192.0.2.8".parse().unwrap_or([0, 0, 0, 0].into());
        let start = std::time::Instant::now();
        for _ in 0..9 {
            throttle.record_failure(ip, "", start);
        }
        assert!(throttle.locked_out(ip, "", start).is_none());
        throttle.record_failure(ip, "", start);
        assert!(throttle.locked_out(ip, "", start).is_some());
        assert!(throttle.locked_out(other, "", start).is_none());
        assert!(
            throttle
                .locked_out(
                    ip,
                    "",
                    start + THROTTLE_WINDOW + std::time::Duration::from_secs(1)
                )
                .is_none()
        );
        // Another scope has a budget of its own.
        assert!(throttle.locked_out(ip, "/radio", start).is_none());
        // IPv6 clients share a /64 budget.
        let v6a: std::net::IpAddr = "2001:db8::1".parse().unwrap_or(ip);
        let v6b: std::net::IpAddr = "2001:db8::ffff".parse().unwrap_or(ip);
        for _ in 0..10 {
            throttle.record_failure(v6a, "", start);
        }
        assert!(throttle.locked_out(v6b, "", start).is_some());
        throttle.record_success(v6a, "");
        assert!(throttle.locked_out(v6b, "", start).is_none());
    }
    #[tokio::test]
    async fn inspection_pagination_and_control_use_domain_lifecycle()
    -> Result<(), Box<dyn std::error::Error>> {
        let runtime = runtime()?;
        let mount = runtime.mount("/nested/x.mp3")?.ok_or(Error::NotFound)?;
        let value = body(route(&authorized("GET", "/api/mounts")?, &runtime)).await?;
        assert_eq!(value[0]["source"], serde_json::Value::Null);
        assert_eq!(value[0]["listener_limit"], 3);
        assert_eq!(
            body(route(
                &authorized("GET", "/api/sources/nested/x.mp3")?,
                &runtime
            ))
            .await?,
            serde_json::Value::Null
        );
        assert_eq!(
            body(route(
                &authorized("DELETE", "/api/sources/nested/x.mp3")?,
                &runtime
            ))
            .await?["error"]["code"],
            "source_not_connected"
        );
        let mut source = mount.claim(protocol::SourceMetadata::default())?;
        source.start()?;
        let global = std::sync::Arc::new(tokio::sync::Semaphore::new(10));
        let a = mount.listener(&global)?;
        let b = mount.listener(&global)?;
        let c = mount.listener(&global)?;
        let value = body(route(
            &authorized("GET", "/api/listeners?mount=%2Fnested%2Fx.mp3&limit=2")?,
            &runtime,
        ))
        .await?;
        assert_eq!(value["items"].as_array().ok_or("items")?.len(), 2);
        let cursor = value["next_after"].as_str().ok_or("cursor")?;
        let next = body(route(
            &authorized(
                "GET",
                &format!("/api/listeners?mount=%2Fnested%2Fx.mp3&limit=2&after={cursor}"),
            )?,
            &runtime,
        ))
        .await?;
        assert_eq!(next["items"].as_array().ok_or("items")?.len(), 1);
        assert!(next["next_after"].is_null());
        for query in [
            "limit=0",
            "limit=201",
            "limit=bad",
            "limit=1&limit=2",
            "after=not-an-id",
            "offset=0",
        ] {
            let response = route(
                &authorized(
                    "GET",
                    &format!("/api/listeners?mount=%2Fnested%2Fx.mp3&{query}"),
                )?,
                &runtime,
            );
            assert_eq!(body(response).await?["error"]["code"], "invalid_pagination");
        }
        let id = value["items"][0]["id"].as_str().ok_or("id")?;
        assert_eq!(
            body(route(
                &authorized("GET", &format!("/api/listeners/{id}"))?,
                &runtime
            ))
            .await?["id"],
            id
        );
        for _ in 0..2 {
            assert_eq!(
                route(
                    &authorized("DELETE", &format!("/api/listeners/{id}"))?,
                    &runtime
                )
                .status(),
                StatusCode::NO_CONTENT
            );
        }
        drop(a);
        drop(b);
        drop(c);
        assert_eq!(
            body(route(
                &authorized("GET", &format!("/api/listeners/{id}"))?,
                &runtime
            ))
            .await?["error"]["code"],
            "listener_not_found"
        );
        let generation = source.generation.id;
        assert_eq!(
            route(
                &authorized(
                    "DELETE",
                    &format!("/api/sources/nested/x.mp3?generation={}", generation + 1)
                )?,
                &runtime
            )
            .status(),
            StatusCode::CONFLICT
        );
        assert!(!source.generation.cancelled.is_cancelled());
        assert_eq!(
            route(
                &authorized(
                    "DELETE",
                    &format!("/api/sources/nested/x.mp3?generation={generation}")
                )?,
                &runtime
            )
            .status(),
            StatusCode::NO_CONTENT
        );
        assert!(source.generation.cancelled.is_cancelled());
        drop(source);
        assert_eq!(
            body(route(&authorized("GET", "/api/stats")?, &runtime)).await?["active_sources"],
            0
        );
        Ok(())
    }
}
