//! Continuous relay adapters. Mounts/rings/listener fanout retain domain ownership.
pub(crate) mod config;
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
    sync::{Arc, Mutex, atomic::Ordering},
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
    Media,
    Framing,
    AudioTimeout,
    Eof,
    Administrative,
    Cancelled,
    Capacity,
    SelfTarget,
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
            Self::Media => "unsupported_or_invalid_media",
            Self::Framing => "invalid_framing",
            Self::AudioTimeout => "audio_timeout",
            Self::Eof => "upstream_eof",
            Self::Administrative => "administrative_stop",
            Self::Cancelled => "cancelled",
            Self::Capacity => "capacity_exhausted",
            Self::SelfTarget => "self_target",
            Self::Internal => "internal_failure",
        }
    }
}
#[derive(Clone, Serialize)]
pub(crate) struct RelayInfo {
    pub mount: String,
    pub state: &'static str,
    pub desired_running: bool,
    pub revision: u64,
    pub attempt: u64,
    pub generation: Option<u64>,
    pub connected_at: Option<u64>,
    pub connection_age_ms: Option<u64>,
    pub next_retry_at: Option<u64>,
    pub retry_in_ms: Option<u64>,
    pub retry_delay_ms: Option<u64>,
    pub stopped_reason: Option<&'static str>,
    pub last_error: Option<&'static str>,
    pub last_upstream_status: Option<u16>,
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
}
pub(crate) struct Relay {
    config: RelayConfig,
    endpoint: Endpoint,
    auth: Option<HeaderValue>,
    state: Mutex<State>,
    changed: watch::Sender<u64>,
}
impl Relay {
    pub(crate) fn new(config: RelayConfig) -> Result<Self, Error> {
        let endpoint = config.endpoint()?;
        let auth = config.authorization()?;
        let (changed, _) = watch::channel(0);
        let info = RelayInfo {
            mount: config.mount.clone(),
            state: "stopped",
            desired_running: config.enabled,
            revision: 0,
            attempt: 0,
            generation: None,
            connected_at: None,
            connection_age_ms: None,
            next_retry_at: None,
            retry_in_ms: None,
            retry_delay_ms: None,
            stopped_reason: Some(if config.enabled {
                "starting"
            } else {
                "disabled"
            }),
            last_error: None,
            last_upstream_status: None,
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
            endpoint,
            auth,
            state: Mutex::new(State {
                info,
                cancel: CancellationToken::new(),
                connected: None,
                retry: None,
            }),
            changed,
        })
    }
    pub(crate) fn snapshot(&self) -> Result<RelayInfo, Error> {
        let state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
        let mut info = state.info.clone();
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
        if run {
            runtime.lifecycle.admit()?;
            if runtime.shutdown.is_cancelled() {
                return Err(Error::ShuttingDown);
            }
        }
        {
            let mut state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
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
            state.info.stopped_reason = if run {
                None
            } else {
                Some("administrative_stop")
            };
            state.info.next_retry_at = None;
            state.info.retry_delay_ms = None;
            state.retry = None;
            self.changed.send_replace(revision);
        }
        self.snapshot()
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
        self.update(revision, |s| {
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
            if runtime.shutdown.is_cancelled() {
                let _ = self.stopped(revision, "shutdown");
                break;
            }
            if last_revision != revision {
                delay = self.config.initial_backoff_ms;
                last_revision = revision;
            }
            if runtime.lifecycle.is_draining() {
                let _ = self.stopped(revision, "server_draining");
            }
            if !run || runtime.lifecycle.is_draining() {
                // Finish the previous cancellation before starting any successor.
                self.update(revision, |s| {
                    s.info.state = "stopped";
                    s.info.generation = None;
                    s.info.connected_at = None;
                    s.connected = None;
                })
                .or_else(|failure| match failure {
                    Failure::Cancelled => Ok(()),
                    _ => Err(Error::StateUnavailable),
                })?;
                tokio::select! {biased; _=runtime.shutdown.cancelled()=>{}, _=changed.changed()=>{}}
                continue;
            }
            self.update(revision, |s| {
                s.info.state = "connecting";
                s.info.stopped_reason = None;
                s.info.next_retry_at = None;
                s.info.retry_delay_ms = None;
                s.retry = None;
                s.info.generation = None;
                s.info.connected_at = None;
                s.connected = None;
                s.info.attempt = s.info.attempt.saturating_add(1);
                s.info.attempts_total = s.info.attempts_total.saturating_add(1);
            })
            .or_else(|failure| match failure {
                Failure::Cancelled => Ok(()),
                _ => Err(Error::StateUnavailable),
            })?;
            let scope = AttemptTasks(TaskScope::default());
            let context = Attempt {
                transport: &transport,
                tasks: &scope.0,
                own,
                cancel: &cancel,
            };
            let result = self.attempt(revision, &runtime, &context).await;
            scope.0.close().await;
            let stable = {
                let state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
                state.connected.is_some_and(|i| {
                    i.elapsed() >= Duration::from_millis(self.config.stable_connection_ms)
                })
            };
            if stable {
                delay = self.config.initial_backoff_ms;
            }
            let current = self.snapshot()?;
            if current.revision != revision {
                continue;
            }
            if runtime.shutdown.is_cancelled() {
                let _ = self.stopped(revision, "shutdown");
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
            runtime
                .metrics
                .relay_failures
                .fetch_add(1, Ordering::Relaxed);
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
            tokio::select! {biased; _=runtime.shutdown.cancelled()=>{}, _=cancel.cancelled()=>{}, _=runtime.lifecycle.drained()=>{}, _=sleep_until(retry)=>{}}
            delay = delay.saturating_mul(2).min(self.config.max_backoff_ms);
        }
        Ok(())
    }
    async fn attempt(
        &self,
        revision: u64,
        runtime: &Runtime,
        context: &Attempt<'_>,
    ) -> Result<(), Failure> {
        let mount = runtime
            .mounts
            .get(&self.config.mount)
            .ok_or(Failure::Internal)?;
        runtime
            .metrics
            .relay_attempts
            .fetch_add(1, Ordering::Relaxed);
        let response = tokio::select! {biased;
            _=runtime.shutdown.cancelled()=>return Err(Failure::Cancelled),
            _=context.cancel.cancelled()=>return Err(Failure::Cancelled),
            _=runtime.lifecycle.drained()=>return Err(Failure::Cancelled),
            result=context.transport.open(&self.endpoint,&self.config,self.auth.as_ref(),context.tasks,context.own)=>result?,
        };
        let (metadata, interval) =
            metadata::response_metadata(response.headers()).map_err(|_| Failure::Media)?;
        let mut lease = mount.claim(metadata).map_err(|_| Failure::Capacity)?;
        lease.start().map_err(|_| Failure::Internal)?;
        let reconnect = self
            .snapshot()
            .map_err(|_| Failure::Internal)?
            .connections_total
            != 0;
        runtime
            .metrics
            .relay_connections
            .fetch_add(1, Ordering::Relaxed);
        if reconnect {
            runtime
                .metrics
                .relay_reconnects
                .fetch_add(1, Ordering::Relaxed);
        }
        self.update(revision, |s| {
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
        tracing::info!(mount=%self.config.mount,state="connected",generation=lease.generation.id,"relay transition");
        let mut demux = metadata::Demux::new(interval);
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
            runtime
                .metrics
                .relay_body_bytes
                .fetch_add(data.len() as u64, Ordering::Relaxed);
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
                s.info.audio_bytes_total = s.info.audio_bytes_total.saturating_add(audio as u64);
                s.info.metadata_rejections_total =
                    s.info.metadata_rejections_total.saturating_add(rejected);
            })?;
            runtime
                .metrics
                .relay_audio_bytes
                .fetch_add(audio as u64, Ordering::Relaxed);
            runtime
                .metrics
                .relay_metadata_rejections
                .fetch_add(rejected, Ordering::Relaxed);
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
