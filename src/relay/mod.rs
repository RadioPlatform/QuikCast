//! Continuous relay adapters. Mounts/rings/listener fanout retain domain ownership.
pub(crate) mod config;
mod hls;
mod metadata;
pub(crate) mod transport;

use crate::{
    error::{DisconnectReason, Error},
    server::Runtime,
};
use config::{Endpoint, RelayConfig};
use http::HeaderValue;
use http_body_util::BodyExt;
use serde::Serialize;
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, sleep_until, timeout_at},
};
use tokio_util::sync::CancellationToken;
use transport::{TaskScope, Transport};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Failure {
    Dns,
    Connect,
    Tls,
    ConnectTimeout,
    HeaderTimeout,
    Headers,
    Status(u16),
    Redirect,
    Media,
    Framing,
    AudioTimeout,
    Eof,
    Administrative,
    Cancelled,
    Capacity,
    Ownership,
    SelfTarget,
    Blocked,
    Internal,
}
impl Failure {
    fn label(self) -> &'static str {
        match self {
            Self::Dns => "dns_failure",
            Self::Connect => "connect_failure",
            Self::Tls => "tls_failure",
            Self::ConnectTimeout => "connect_timeout",
            Self::HeaderTimeout => "header_timeout",
            Self::Headers => "invalid_http_response",
            Self::Status(401 | 403) => "upstream_authentication",
            Self::Status(_) => "upstream_status",
            Self::Redirect => "redirect_failure",
            Self::Media => "unsupported_or_invalid_media",
            Self::Framing => "invalid_framing",
            Self::AudioTimeout => "audio_timeout",
            Self::Eof => "upstream_eof",
            Self::Administrative => "administrative_stop",
            Self::Cancelled => "cancelled",
            Self::Capacity => "capacity_exhausted",
            Self::Ownership => "local_source_occupied",
            Self::SelfTarget => "self_target",
            Self::Blocked => "destination_not_allowed",
            Self::Internal => "internal_failure",
        }
    }
}
#[derive(Clone, Serialize)]
pub(crate) struct RelayInfo {
    pub mount: String,
    pub upstream_count: usize,
    pub current_upstream_index: Option<usize>,
    pub current_upstream: Option<String>,
    pub upstream_usable: bool,
    pub attempt_cycle: u64,
    pub consecutive_failures: u64,
    pub last_failure: Option<&'static str>,
    pub state: &'static str,
    pub desired_running: bool,
    pub revision: u64,
    pub attempt: u64,
    pub generation: Option<u64>,
    pub connected_at: Option<u64>,
    pub connected_since: Option<String>,
    pub backoff_until: Option<String>,
    pub connection_age_ms: Option<u64>,
    pub next_retry_at: Option<u64>,
    pub retry_in_ms: Option<u64>,
    pub retry_delay_ms: Option<u64>,
    pub stopped_reason: Option<&'static str>,
    pub last_error: Option<&'static str>,
    pub last_upstream_status: Option<u16>,
    pub failovers_total: u64,
    pub upstream_failures_total: u64,
    pub cycles_exhausted_total: u64,
    pub attempts_total: u64,
    pub connections_total: u64,
    pub reconnects_total: u64,
    pub response_body_bytes_total: u64,
    pub audio_bytes_total: u64,
    pub metadata_rejections_total: u64,
    pub allocation_reservation_bytes: usize,
}
struct State {
    info: RelayInfo,
    cancel: CancellationToken,
    connected: Option<Instant>,
    retry: Option<Instant>,
    /// When an on-demand relay last saw no listeners.
    idle_since: Option<Instant>,
}
pub(crate) struct Relay {
    config: RelayConfig,
    upstreams: Vec<Upstream>,
    state: Mutex<State>,
    changed: watch::Sender<u64>,
    retired: CancellationToken,
}
struct Upstream {
    endpoint: Endpoint,
    auth: Option<HeaderValue>,
    identity: String,
}
impl Relay {
    pub(crate) fn new(config: RelayConfig) -> Result<Self, Error> {
        let upstreams = config
            .upstream_configs()?
            .into_iter()
            .enumerate()
            .map(|(index, upstream)| {
                let endpoint = upstream.endpoint()?;
                // Origin only: path and query can both contain bearer-like tokens.
                let identity = format!(
                    "{}://{}",
                    if endpoint.tls { "https" } else { "http" },
                    endpoint.uri.authority().ok_or(Error::StateUnavailable)?
                );
                Ok(Upstream {
                    endpoint,
                    auth: upstream.authorization().map_err(|e| {
                        if config.upstreams.is_some() {
                            e.context(config.upstream_field(index))
                        } else {
                            e
                        }
                    })?,
                    identity,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let (changed, _) = watch::channel(0);
        let info = RelayInfo {
            mount: config.mount.clone(),
            upstream_count: upstreams.len(),
            current_upstream_index: None,
            current_upstream: None,
            upstream_usable: false,
            attempt_cycle: 0,
            consecutive_failures: 0,
            last_failure: None,
            state: "stopped",
            desired_running: config.enabled && !config.on_demand,
            revision: 0,
            attempt: 0,
            generation: None,
            connected_at: None,
            connected_since: None,
            backoff_until: None,
            connection_age_ms: None,
            next_retry_at: None,
            retry_in_ms: None,
            retry_delay_ms: None,
            stopped_reason: Some(if !config.enabled {
                "disabled"
            } else if config.on_demand {
                "idle"
            } else {
                "starting"
            }),
            last_error: None,
            last_upstream_status: None,
            failovers_total: 0,
            upstream_failures_total: 0,
            cycles_exhausted_total: 0,
            attempts_total: 0,
            connections_total: 0,
            reconnects_total: 0,
            response_body_bytes_total: 0,
            audio_bytes_total: 0,
            metadata_rejections_total: 0,
            allocation_reservation_bytes: config::WORKER_RESERVATION,
        };
        Ok(Self {
            config,
            upstreams,
            state: Mutex::new(State {
                info,
                cancel: CancellationToken::new(),
                connected: None,
                retry: None,
                idle_since: None,
            }),
            changed,
            retired: CancellationToken::new(),
        })
    }
    pub(crate) fn same_configuration(&self, old: &Self) -> bool {
        let timing = |config: &RelayConfig| {
            let mut config = config.clone();
            config.url = None;
            config.urls = None;
            config.upstreams = None;
            config.username = None;
            config.secret_file = None;
            config
        };
        timing(&self.config) == timing(&old.config)
            && self.upstreams.len() == old.upstreams.len()
            && self
                .upstreams
                .iter()
                .zip(&old.upstreams)
                .all(|(a, b)| a.endpoint.uri == b.endpoint.uri && a.auth == b.auth)
    }
    pub(crate) fn inherit_control(&self, old: &Self) -> Result<(), Error> {
        let previous = old.snapshot()?;
        let mut state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
        state.info.revision = previous
            .revision
            .checked_add(1)
            .ok_or(Error::SequenceExhausted)?;
        if self.config.enabled == old.config.enabled {
            state.info.desired_running = previous.desired_running;
            if !previous.desired_running {
                state.info.stopped_reason =
                    if self.config.on_demand && previous.stopped_reason == Some("idle") {
                        Some("idle")
                    } else {
                        Some("administrative_stop")
                    };
            }
        }
        Ok(())
    }
    /// A retired identity cannot be resurrected by an already admitted admin request.
    pub(crate) fn retire(&self) {
        self.retired.cancel();
        if let Ok(state) = self.state.lock() {
            state.cancel.cancel();
        }
    }
    pub(crate) fn snapshot(&self) -> Result<RelayInfo, Error> {
        let state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
        let mut info = state.info.clone();
        info.connected_since = info.connected_at.map(crate::observability::timestamp);
        info.backoff_until = info.next_retry_at.map(crate::observability::timestamp);
        info.connection_age_ms = state.connected.map(|i| i.elapsed().as_millis() as u64);
        info.retry_in_ms = state
            .retry
            .map(|i| i.saturating_duration_since(Instant::now()).as_millis() as u64);
        Ok(info)
    }
    pub(crate) fn command(
        &self,
        run: bool,
        expected: Option<u64>,
        runtime: &Runtime,
    ) -> Result<RelayInfo, Error> {
        self.command_for(run, expected, runtime, "administrative_stop")
    }
    fn command_for(
        &self,
        run: bool,
        expected: Option<u64>,
        runtime: &Runtime,
        stop_reason: &'static str,
    ) -> Result<RelayInfo, Error> {
        if run {
            runtime.lifecycle.admit()?;
            if runtime.shutdown.is_cancelled() {
                return Err(Error::ShuttingDown);
            }
        }
        {
            let mut state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
            if self.retired.is_cancelled() {
                return Err(Error::RelayConflict);
            }
            if expected.is_some_and(|n| n != state.info.revision) {
                return Err(Error::RelayConflict);
            }
            let revision = state
                .info
                .revision
                .checked_add(1)
                .ok_or(Error::SequenceExhausted)?;
            state.cancel.cancel();
            state.cancel = CancellationToken::new();
            state.info.revision = revision;
            state.info.desired_running = run;
            state.info.stopped_reason = if run { None } else { Some(stop_reason) };
            state.idle_since = None;
            state.info.next_retry_at = None;
            state.info.retry_delay_ms = None;
            state.retry = None;
            self.changed.send_replace(revision);
        }
        self.snapshot()
    }
    fn encoding(&self) -> &'static encoding_rs::Encoding {
        self.config
            .charset
            .as_deref()
            .and_then(crate::charset::lookup)
            .unwrap_or(encoding_rs::UTF_8)
    }
    pub(crate) fn on_demand(&self) -> bool {
        self.config.on_demand
    }
    pub(crate) fn wake_wait(&self) -> Duration {
        Duration::from_millis(self.config.wake_wait_ms)
    }
    /// A listener wants this mount: start an idle on-demand relay. Relays that were
    /// stopped or disabled by an operator stay stopped.
    pub(crate) fn wake(&self, runtime: &Runtime) -> Result<(), Error> {
        if !self.config.on_demand {
            return Ok(());
        }
        let revision = {
            let mut state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
            if self.retired.is_cancelled() {
                return Ok(());
            }
            state.idle_since = None;
            if state.info.desired_running || state.info.stopped_reason != Some("idle") {
                return Ok(());
            }
            state.info.revision
        };
        match self.command_for(true, Some(revision), runtime, "administrative_stop") {
            Ok(_) | Err(Error::RelayConflict) => Ok(()),
            Err(error) => Err(error),
        }
    }
    /// Called about once a second with the number of people wanting this mount.
    /// Stops a running on-demand relay that has had no listeners for the idle timeout.
    pub(crate) fn idle_check(&self, listeners: usize, runtime: &Runtime) {
        if !self.config.on_demand {
            return;
        }
        let revision = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if listeners > 0 || !state.info.desired_running || self.retired.is_cancelled() {
                state.idle_since = None;
                return;
            }
            let since = *state.idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() < Duration::from_millis(self.config.idle_timeout_ms) {
                return;
            }
            state.info.revision
        };
        if self
            .command_for(false, Some(revision), runtime, "idle")
            .is_ok()
        {
            tracing::info!(mount=%self.config.mount, "on-demand relay idle; disconnected");
        }
    }
    pub(crate) fn disconnect_source(
        &self,
        mount: &crate::mounts::Mount,
        target: &Arc<crate::mounts::Generation>,
    ) -> Result<bool, Error> {
        let mut state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
        if state.info.generation != Some(target.id) {
            return Ok(false);
        }
        let revision = state
            .info
            .revision
            .checked_add(1)
            .ok_or(Error::SequenceExhausted)?;
        if !mount.disconnect_source(target)? {
            return Ok(false);
        }
        state.cancel.cancel();
        state.cancel = CancellationToken::new();
        state.info.revision = revision;
        state.info.desired_running = false;
        state.info.stopped_reason = Some("administrative_stop");
        state.info.next_retry_at = None;
        state.info.retry_delay_ms = None;
        state.retry = None;
        self.changed.send_replace(revision);
        Ok(true)
    }
    fn update(&self, revision: u64, update: impl FnOnce(&mut State)) -> Result<(), Failure> {
        let mut state = self.state.lock().map_err(|_| Failure::Internal)?;
        if state.info.revision != revision {
            return Err(Failure::Cancelled);
        }
        update(&mut state);
        Ok(())
    }
    fn stopped(&self, revision: u64, reason: &'static str) -> Result<(), Failure> {
        tracing::debug!(mount=%self.config.mount, state="stopped", reason, "relay transition");
        self.update(revision, |s| {
            s.info.current_upstream_index = None;
            s.info.current_upstream = None;
            s.info.upstream_usable = false;
            s.info.state = "stopped";
            s.info.desired_running = false;
            s.info.stopped_reason = Some(reason);
            s.info.generation = None;
            s.info.connected_at = None;
            s.connected = None;
            s.info.next_retry_at = None;
            s.info.retry_delay_ms = None;
            s.retry = None;
        })
    }
    pub(crate) async fn run(
        self: Arc<Self>,
        runtime: Arc<Runtime>,
        transport: Arc<Transport>,
        own: [SocketAddr; 2],
    ) -> Result<(), Error> {
        let mut changed = self.changed.subscribe();
        let mut delay = self.config.initial_backoff_ms;
        let mut last_revision = 0;
        let mut index = 0;
        let mut pending_failover: Option<(usize, Failure)> = None;
        loop {
            changed.borrow_and_update();
            let (revision, run, cancel) = {
                let state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
                (
                    state.info.revision,
                    state.info.desired_running,
                    state.cancel.clone(),
                )
            };
            if runtime.shutdown.is_cancelled() || self.retired.is_cancelled() {
                let _ = self.stopped(
                    revision,
                    if self.retired.is_cancelled() {
                        "configuration_reload"
                    } else {
                        "shutdown"
                    },
                );
                break;
            }
            if last_revision != revision {
                delay = self.config.initial_backoff_ms;
                last_revision = revision;
                index = 0;
                pending_failover = None;
                self.update(revision, |s| {
                    s.info.consecutive_failures = 0;
                })
                .or_else(|f| match f {
                    Failure::Cancelled => Ok(()),
                    _ => Err(Error::StateUnavailable),
                })?;
            }
            if runtime.lifecycle.is_draining() {
                let _ = self.stopped(revision, "server_draining");
            }
            if !run || runtime.lifecycle.is_draining() {
                // Finish the previous cancellation before starting any successor.
                self.update(revision, |s| {
                    s.info.current_upstream_index = None;
                    s.info.current_upstream = None;
                    s.info.upstream_usable = false;
                    s.info.state = "stopped";
                    s.info.generation = None;
                    s.info.connected_at = None;
                    s.connected = None;
                })
                .or_else(|failure| match failure {
                    Failure::Cancelled => Ok(()),
                    _ => Err(Error::StateUnavailable),
                })?;
                tokio::select! {biased; _=runtime.shutdown.cancelled()=>{}, _=self.retired.cancelled()=>{}, _=changed.changed()=>{}}
                continue;
            }
            let connecting = self.update(revision, |s| {
                s.info.current_upstream_index = Some(index);
                s.info.current_upstream = Some(self.upstreams[index].identity.clone());
                s.info.upstream_usable = false;
                if index == 0 {
                    s.info.attempt_cycle = s.info.attempt_cycle.saturating_add(1);
                }
                s.info.state = "connecting";
                s.info.stopped_reason = None;
                s.info.next_retry_at = None;
                s.info.retry_delay_ms = None;
                s.retry = None;
                s.info.generation = None;
                s.info.connected_at = None;
                s.connected = None;
                if pending_failover.is_some() {
                    s.info.failovers_total = s.info.failovers_total.saturating_add(1);
                }
                s.info.attempt = s.info.attempt.saturating_add(1);
                s.info.attempts_total = s.info.attempts_total.saturating_add(1);
            });
            match connecting {
                Ok(()) => {}
                Err(Failure::Cancelled) => continue,
                Err(_) => return Err(Error::StateUnavailable),
            }
            tracing::debug!(mount=%self.config.mount, state="connecting", upstream_index=index, origin=%self.upstreams[index].identity, "relay transition");
            if let Some((previous, failure)) = pending_failover.take() {
                crate::observability::add(&runtime.metrics.relay_failovers, 1);
                tracing::info!(mount=%self.config.mount, upstream_index=previous, next_upstream_index=index, failure_reason=failure.label(), "relay failing over");
            }
            let scope = AttemptTasks(TaskScope::default());
            let context = Attempt {
                transport: &transport,
                tasks: &scope.0,
                own,
                cancel: &cancel,
            };
            let result = tokio::select! {
                biased;
                _=self.retired.cancelled()=>Err(Failure::Cancelled),
                result=self.attempt(revision, index, &runtime, &context)=>result,
            };
            scope.0.close().await;
            let stable = {
                let state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
                state.connected.is_some_and(|i| {
                    i.elapsed() >= Duration::from_millis(self.config.stable_connection_ms)
                })
            };
            if stable {
                delay = self.config.initial_backoff_ms;
                self.update(revision, |s| {
                    s.info.consecutive_failures = 0;
                })
                .or_else(|f| match f {
                    Failure::Cancelled => Ok(()),
                    _ => Err(Error::StateUnavailable),
                })?;
            }
            let current = self.snapshot()?;
            if current.revision != revision {
                continue;
            }
            if runtime.shutdown.is_cancelled() || self.retired.is_cancelled() {
                let _ = self.stopped(
                    revision,
                    if self.retired.is_cancelled() {
                        "configuration_reload"
                    } else {
                        "shutdown"
                    },
                );
                break;
            }
            if runtime.lifecycle.is_draining() {
                let _ = self.stopped(revision, "server_draining");
                continue;
            }
            let failure = result.err().unwrap_or(Failure::Eof);
            if matches!(failure, Failure::Administrative) {
                let _ = self.stopped(revision, "administrative_stop");
                continue;
            }
            crate::observability::add(&runtime.metrics.relay_failures, 1);
            let remote = !matches!(
                failure,
                Failure::Ownership | Failure::Capacity | Failure::Internal | Failure::Cancelled
            );
            let failed = self.update(revision, |s| {
                s.info.last_error = Some(failure.label());
                s.info.last_upstream_status = if let Failure::Status(code) = failure {
                    Some(code)
                } else {
                    None
                };
                s.info.current_upstream_index = None;
                s.info.current_upstream = None;
                s.info.upstream_usable = false;
                s.info.generation = None;
                s.info.connected_at = None;
                s.connected = None;
                if remote {
                    if index + 1 == self.upstreams.len() {
                        s.info.cycles_exhausted_total =
                            s.info.cycles_exhausted_total.saturating_add(1);
                    }
                    s.info.upstream_failures_total =
                        s.info.upstream_failures_total.saturating_add(1);
                    s.info.last_failure = Some(failure.label());
                    s.info.consecutive_failures = s.info.consecutive_failures.saturating_add(1);
                }
            });
            match failed {
                Ok(()) => {}
                Err(Failure::Cancelled) => continue,
                Err(_) => return Err(Error::StateUnavailable),
            }
            if remote {
                crate::observability::add(&runtime.metrics.relay_upstream_failures, 1);
                tracing::info!(mount=%self.config.mount, upstream_index=index, failure_reason=failure.label(), "relay upstream failed");
                if index + 1 < self.upstreams.len() {
                    let next = index + 1;
                    pending_failover = Some((index, failure));
                    index = next;
                    continue;
                }
                crate::observability::add(&runtime.metrics.relay_cycles_exhausted, 1);
                tracing::info!(mount=%self.config.mount, upstream_index=index, "relay upstreams exhausted");
                index = 0;
            }
            let mut random = [0u8; 8];
            getrandom::fill(&mut random).map_err(|_| Error::StateUnavailable)?;
            let wait = backoff_delay(
                delay,
                self.config.initial_backoff_ms,
                self.config.max_backoff_ms,
                self.config.jitter_percent,
                u64::from_le_bytes(random),
            );
            let retry = Instant::now() + Duration::from_millis(wait);
            self.update(revision, |s| {
                s.info.state = "backoff";
                s.info.last_error = Some(failure.label());
                s.info.last_upstream_status = match failure {
                    Failure::Status(code) => Some(code),
                    _ => None,
                };
                s.info.generation = None;
                s.connected = None;
                s.info.connected_at = None;
                s.info.next_retry_at = Some(crate::management::unix_ms().saturating_add(wait));
                s.info.retry_delay_ms = Some(wait);
                s.retry = Some(retry);
            })
            .or_else(|failure| match failure {
                Failure::Cancelled => Ok(()),
                _ => Err(Error::StateUnavailable),
            })?;
            tracing::debug!(mount=%self.config.mount,state="backoff",reason=failure.label(),"relay transition");
            tokio::select! {biased; _=runtime.shutdown.cancelled()=>{}, _=cancel.cancelled()=>{}, _=self.retired.cancelled()=>{}, _=runtime.lifecycle.drained()=>{}, _=sleep_until(retry)=>{}}
            delay = delay.saturating_mul(2).min(self.config.max_backoff_ms);
        }
        Ok(())
    }
    /// Counts bytes read from the upstream (playlists, segments, audio).
    fn count_body(&self, revision: u64, runtime: &Runtime, bytes: usize) -> Result<(), Failure> {
        crate::observability::add(&runtime.metrics.relay_body_bytes, bytes as u64);
        self.update(revision, |s| {
            s.info.response_body_bytes_total = s
                .info
                .response_body_bytes_total
                .saturating_add(bytes as u64)
        })
    }
    /// Counts audio published to the mount.
    fn audio_published(
        &self,
        revision: u64,
        runtime: &Runtime,
        mount: &Arc<crate::mounts::Mount>,
        audio: usize,
    ) -> Result<(), Failure> {
        self.update(revision, |s| {
            s.info.upstream_usable = mount.metadata().is_ok();
            s.info.audio_bytes_total = s.info.audio_bytes_total.saturating_add(audio as u64);
        })?;
        crate::observability::add(&runtime.metrics.relay_audio_bytes, audio as u64);
        Ok(())
    }
    /// Records a newly admitted upstream: metrics, state and the log line.
    fn connected(
        &self,
        revision: u64,
        index: usize,
        runtime: &Runtime,
        mount: &Arc<crate::mounts::Mount>,
        lease: &crate::mounts::SourceLease,
    ) -> Result<(), Failure> {
        let reconnect = self
            .snapshot()
            .map_err(|_| Failure::Internal)?
            .connections_total
            != 0;
        crate::observability::add(&runtime.metrics.relay_connections, 1);
        if reconnect {
            crate::observability::add(&runtime.metrics.relay_reconnects, 1);
        }
        self.update(revision, |s| {
            s.info.upstream_usable = mount.metadata().is_ok();
            s.info.state = "connected";
            s.info.generation = Some(lease.generation.id);
            s.info.connected_at = Some(crate::management::unix_ms());
            s.info.last_error = None;
            s.info.last_upstream_status = None;
            s.connected = Some(Instant::now());
            if s.info.connections_total != 0 {
                s.info.reconnects_total = s.info.reconnects_total.saturating_add(1);
            }
            s.info.connections_total = s.info.connections_total.saturating_add(1);
        })?;
        tracing::info!(mount=%self.config.mount,state="connected",generation=lease.generation.id,upstream_index=index,"relay upstream connected");
        Ok(())
    }
    async fn attempt(
        &self,
        revision: u64,
        index: usize,
        runtime: &Runtime,
        context: &Attempt<'_>,
    ) -> Result<(), Failure> {
        runtime.lifecycle.admit().map_err(|_| Failure::Cancelled)?;
        let upstream = &self.upstreams[index];
        let mount = runtime
            .mounts()
            .get(&self.config.mount)
            .cloned()
            .ok_or(Failure::Internal)?;
        crate::observability::add(&runtime.metrics.relay_attempts, 1);
        let response = tokio::select! {biased;
            _=runtime.shutdown.cancelled()=>return Err(Failure::Cancelled),
            _=context.cancel.cancelled()=>return Err(Failure::Cancelled),
            _=runtime.lifecycle.drained()=>return Err(Failure::Cancelled),
            result=context.transport.open(&upstream.endpoint,&self.config,upstream.auth.as_ref(),context.tasks,context.own)=>result?,
        };
        let content_type = response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok());
        if let Some(resolved) = response.extensions().get::<transport::Resolved>()
            && hls::is_playlist(content_type, &resolved.endpoint)
        {
            return self
                .attempt_hls(revision, index, runtime, context, response)
                .await;
        }
        let (metadata, interval) =
            metadata::response_metadata(response.headers()).map_err(|_| Failure::Media)?;
        let mut lease = mount.claim(metadata).map_err(|error| match error {
            Error::DuplicateSource => Failure::Ownership,
            Error::ShuttingDown | Error::ServerDraining => Failure::Cancelled,
            Error::StateUnavailable => Failure::Internal,
            _ => Failure::Capacity,
        })?;
        lease.start().map_err(|_| Failure::Internal)?;
        self.connected(revision, index, runtime, &mount, &lease)?;
        let mut demux = metadata::Demux::new(interval, self.encoding());
        let mut body = response.into_body();
        let mut deadline = Instant::now() + Duration::from_millis(self.config.audio_timeout_ms);
        loop {
            let frame = tokio::select! {biased;
                _=runtime.shutdown.cancelled()=>{lease.reason=DisconnectReason::Shutdown;return Err(Failure::Cancelled);},
                _=context.cancel.cancelled()=>return Err(Failure::Cancelled),
                _=lease.generation.cancelled.cancelled()=>return Err(if lease.generation.administratively_cancelled(){Failure::Administrative}else{Failure::Cancelled}),
                result=timeout_at(deadline,body.frame())=>result.map_err(|_|{lease.reason=DisconnectReason::SourceTimeout;Failure::AudioTimeout})?,
            };
            let Some(frame) = frame else {
                demux.finish().map_err(|_| Failure::Framing)?;
                lease.finish().map_err(|_| Failure::Media)?;
                return Err(Failure::Eof);
            };
            let frame = frame.map_err(|_| Failure::Framing)?;
            let data = frame.into_data().map_err(|_| Failure::Framing)?;
            crate::observability::add(&runtime.metrics.relay_body_bytes, data.len() as u64);
            self.update(revision, |s| {
                s.info.response_body_bytes_total = s
                    .info
                    .response_body_bytes_total
                    .saturating_add(data.len() as u64)
            })?;
            let generation = lease.generation.clone();
            let mut rejected = 0u64;
            let audio = demux
                .feed(&data, |part| {
                    match part {
                        metadata::Part::Audio(audio) => lease.publish(
                            audio,
                            &runtime.metrics,
                            runtime.limits.ring_bytes.min(crate::config::CHUNK_BYTES),
                        )?,
                        metadata::Part::Title(title) => {
                            generation.set_relay_title(title, &runtime.metrics)?
                        }
                        metadata::Part::RejectedMetadata => rejected = rejected.saturating_add(1),
                    }
                    Ok(())
                })
                .map_err(|_| {
                    lease.reason = DisconnectReason::MalformedInput;
                    Failure::Media
                })?;
            self.update(revision, |s| {
                s.info.upstream_usable = mount.metadata().is_ok();
                s.info.audio_bytes_total = s.info.audio_bytes_total.saturating_add(audio as u64);
                s.info.metadata_rejections_total =
                    s.info.metadata_rejections_total.saturating_add(rejected);
            })?;
            crate::observability::add(&runtime.metrics.relay_audio_bytes, audio as u64);
            crate::observability::add(&runtime.metrics.relay_metadata_rejections, rejected);
            if audio != 0 {
                deadline = Instant::now() + Duration::from_millis(self.config.audio_timeout_ms);
            }
        }
    }
}
struct Attempt<'a> {
    transport: &'a Transport,
    tasks: &'a TaskScope,
    own: [SocketAddr; 2],
    cancel: &'a CancellationToken,
}
struct AttemptTasks(TaskScope);
impl Drop for AttemptTasks {
    fn drop(&mut self) {
        self.0.abort();
    }
}
fn backoff_delay(base: u64, initial: u64, max: u64, jitter: u8, random: u64) -> u64 {
    let spread = base.saturating_mul(u64::from(jitter)) / 100;
    let low = base.saturating_sub(spread).max(initial);
    let high = base.saturating_add(spread).min(max).max(low);
    low + random % (high - low + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effective_upstream_comparison_preserves_legacy_and_respects_order() -> Result<(), Error> {
        let url = "http://primary.example/live".to_owned();
        let legacy = Relay::new(RelayConfig {
            mount: "/radio".into(),
            url: Some(url.clone()),
            ..RelayConfig::default()
        })?;
        let mut config = legacy.config.clone();
        config.url = None;
        config.urls = Some(vec![url.clone()]);
        let list = Relay::new(config.clone())?;
        assert!(list.same_configuration(&legacy));
        config.urls = None;
        config.upstreams = Some(vec![config::UpstreamConfig {
            url: url.clone(),
            username: None,
            secret_file: None,
        }]);
        assert!(Relay::new(config.clone())?.same_configuration(&legacy));
        config.upstreams = None;
        config.urls = Some(vec![url.clone(), "http://backup.example/live".into()]);
        let ordered = Relay::new(config.clone())?;
        assert!(!ordered.same_configuration(&legacy));
        config
            .urls
            .as_mut()
            .ok_or(Error::StateUnavailable)?
            .reverse();
        assert!(!Relay::new(config)?.same_configuration(&ordered));
        Ok(())
    }
    #[test]
    fn jitter_never_hammers_or_exceeds_cap() {
        for base in [1000, 2000, 4000, 60000] {
            for random in [0, 1, u64::MAX] {
                let n = backoff_delay(base, 1000, 60000, 20, random);
                assert!((1000..=60000).contains(&n));
                assert!(n >= base.saturating_mul(80) / 100);
            }
        }
        assert_eq!(backoff_delay(2000, 1000, 60000, 0, 99), 2000);
    }
}
