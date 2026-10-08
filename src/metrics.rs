use crate::error::{DisconnectReason, Error};
use std::{
    fmt::Write,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

// A fixed metric inventory avoids process-global recorders and user-controlled labels.
// Atomics and a bounded Prometheus snapshot suffice for this slice; no exporter task/queue.
#[derive(Default)]
pub struct Metrics {
    pub(crate) config_reload_attempts: AtomicU64,
    pub(crate) config_reload_successes: AtomicU64,
    pub(crate) config_reload_failures: AtomicU64,
    pub(crate) config_generation: AtomicU64,
    pub(crate) source_access_denied_ip: AtomicU64,
    pub(crate) listener_access_denied_ip: AtomicU64,
    pub(crate) listener_access_denied_geo: AtomicU64,
    pub(crate) listener_access_denied_user_agent: AtomicU64,
    pub(crate) fallback_listener_admissions: AtomicU64,
    pub(crate) relay_failovers: AtomicU64,
    pub(crate) relay_upstream_failures: AtomicU64,
    pub(crate) relay_attempts: AtomicU64,
    pub(crate) relay_connections: AtomicU64,
    pub(crate) relay_reconnects: AtomicU64,
    pub(crate) relay_failures: AtomicU64,
    pub(crate) relay_body_bytes: AtomicU64,
    pub(crate) relay_audio_bytes: AtomicU64,
    pub(crate) relay_metadata_rejections: AtomicU64,
    pub(crate) hls_requests: AtomicU64,
    pub(crate) hls_rejections: AtomicU64,
    pub(crate) hls_allocated: AtomicU64,
    pub(crate) hls_active_uploads: AtomicU64,
    pub(crate) hls_segments: AtomicU64,
    pub(crate) hls_publications: AtomicU64,
    pub(crate) hls_bytes_served: AtomicU64,
    pub(crate) active_sources: AtomicU64,
    pub(crate) active_listeners: AtomicU64,
    pub(crate) listeners_connected: AtomicU64,
    pub(crate) source_connections: AtomicU64,
    pub(crate) bytes_ingested: AtomicU64,
    pub(crate) audio_bytes_served: AtomicU64,
    pub(crate) icy_bytes_served: AtomicU64,
    pub(crate) bytes_served: AtomicU64,
    pub(crate) audio_allocated: AtomicU64,
    pub(crate) metadata_updates: AtomicU64,
    pub(crate) errors: AtomicU64,
    pub(crate) authentication_failures: AtomicU64,
    pub(crate) active_connections: AtomicU64,
    pub(crate) active_handshakes: AtomicU64,
    pub(crate) hls_conflicts: AtomicU64,
    pub(crate) hls_segments_served: AtomicU64,
    pub(crate) log_dropped: AtomicU64,
    pub(crate) admission_rejections: AtomicU64,
    pub(crate) drain_rejections: AtomicU64,
    listener_reasons: [AtomicU64; 9],
    source_reasons: [AtomicU64; 9],
    auth_buckets: [AtomicU64; 7],
    auth_count: AtomicU64,
    auth_sum_us: AtomicU64,
}

impl Metrics {
    pub(crate) fn rejected(&self, error: &Error) {
        // Source ACL accounting occurs at the shared pre-auth gate, independent of framing.
        if matches!(error, Error::SourceAccessDenied) {
            return;
        }
        self.errors.fetch_add(1, Ordering::Relaxed);
        if matches!(error, Error::ServerDraining) {
            self.drain_rejections.fetch_add(1, Ordering::Relaxed);
        }
        if matches!(error, Error::Unauthorized) {
            self.authentication_failures.fetch_add(1, Ordering::Relaxed);
        }
        if matches!(error, Error::HlsConflict) {
            self.hls_conflicts.fetch_add(1, Ordering::Relaxed);
        }
        if matches!(
            error,
            Error::ServerDraining
                | Error::CapacityExhausted
                | Error::ListenerLimitReached
                | Error::DuplicateSource
                | Error::Unauthorized
        ) {
            self.admission_rejections.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub(crate) fn listener_closed(&self, reason: DisconnectReason) {
        self.active_listeners.fetch_sub(1, Ordering::Relaxed);
        self.listener_reasons[reason as usize].fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn source_closed(&self, reason: DisconnectReason) {
        self.active_sources.fetch_sub(1, Ordering::Relaxed);
        self.source_reasons[reason as usize].fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn auth_duration(&self, duration: Duration) {
        let us = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        for (index, upper) in [100, 500, 1000, 5000, 10000, 50000, 100000]
            .iter()
            .enumerate()
        {
            if us <= *upper {
                self.auth_buckets[index].fetch_add(1, Ordering::Relaxed);
                break;
            }
        }
        self.auth_count.fetch_add(1, Ordering::Relaxed);
        self.auth_sum_us.fetch_add(us, Ordering::Relaxed);
    }
    pub(crate) fn slow_consumers(&self) -> u64 {
        self.listener_reasons[DisconnectReason::SlowConsumer as usize].load(Ordering::Relaxed)
    }
    pub fn render(&self, ready: bool) -> String {
        let get = |value: &AtomicU64| value.load(Ordering::Relaxed);
        let mut out = String::with_capacity(4096);
        for (name, value, kind) in [
            (
                "config_reload_attempts_total",
                get(&self.config_reload_attempts),
                "counter",
            ),
            (
                "config_reload_successes_total",
                get(&self.config_reload_successes),
                "counter",
            ),
            (
                "config_reload_failures_total",
                get(&self.config_reload_failures),
                "counter",
            ),
            ("config_generation", get(&self.config_generation), "gauge"),
            (
                "source_access_denied_ip_total",
                get(&self.source_access_denied_ip),
                "counter",
            ),
            (
                "listener_access_denied_ip_total",
                get(&self.listener_access_denied_ip),
                "counter",
            ),
            (
                "listener_access_denied_geo_total",
                get(&self.listener_access_denied_geo),
                "counter",
            ),
            (
                "listener_access_denied_user_agent_total",
                get(&self.listener_access_denied_user_agent),
                "counter",
            ),
            (
                "fallback_listener_admissions_total",
                get(&self.fallback_listener_admissions),
                "counter",
            ),
            ("relay_attempts_total", get(&self.relay_attempts), "counter"),
            (
                "relay_failovers_total",
                get(&self.relay_failovers),
                "counter",
            ),
            (
                "relay_upstream_failures_total",
                get(&self.relay_upstream_failures),
                "counter",
            ),
            (
                "relay_connections_total",
                get(&self.relay_connections),
                "counter",
            ),
            (
                "relay_reconnects_total",
                get(&self.relay_reconnects),
                "counter",
            ),
            ("relay_failures_total", get(&self.relay_failures), "counter"),
            (
                "relay_response_body_bytes_total",
                get(&self.relay_body_bytes),
                "counter",
            ),
            (
                "relay_audio_bytes_total",
                get(&self.relay_audio_bytes),
                "counter",
            ),
            (
                "relay_metadata_rejections_total",
                get(&self.relay_metadata_rejections),
                "counter",
            ),
            (
                "drain_rejections_total",
                get(&self.drain_rejections),
                "counter",
            ),
            ("hls_requests_total", get(&self.hls_requests), "counter"),
            ("hls_rejections_total", get(&self.hls_rejections), "counter"),
            (
                "hls_allocation_reserved_bytes",
                get(&self.hls_allocated),
                "gauge",
            ),
            ("hls_active_uploads", get(&self.hls_active_uploads), "gauge"),
            (
                "hls_segments_accepted_total",
                get(&self.hls_segments),
                "counter",
            ),
            (
                "hls_publications_total",
                get(&self.hls_publications),
                "counter",
            ),
            (
                "hls_bytes_served_total",
                get(&self.hls_bytes_served),
                "counter",
            ),
            ("active_sources", get(&self.active_sources), "gauge"),
            ("active_mounts", get(&self.active_sources), "gauge"),
            ("active_listeners", get(&self.active_listeners), "gauge"),
            ("ready", u64::from(ready), "gauge"),
            (
                "listeners_connected_total",
                get(&self.listeners_connected),
                "counter",
            ),
            (
                "source_connections_total",
                get(&self.source_connections),
                "counter",
            ),
            ("bytes_ingested_total", get(&self.bytes_ingested), "counter"),
            ("bytes_served_total", get(&self.bytes_served), "counter"),
            (
                "audio_bytes_served_total",
                get(&self.audio_bytes_served),
                "counter",
            ),
            (
                "icy_metadata_bytes_served_total",
                get(&self.icy_bytes_served),
                "counter",
            ),
            (
                "retained_audio_allocation_bytes",
                get(&self.audio_allocated),
                "gauge",
            ),
            (
                "slow_consumers_total",
                get(&self.listener_reasons[DisconnectReason::SlowConsumer as usize]),
                "counter",
            ),
            (
                "metadata_updates_total",
                get(&self.metadata_updates),
                "counter",
            ),
            ("errors_total", get(&self.errors), "counter"),
            ("logging_dropped_total", get(&self.log_dropped), "counter"),
            (
                "admission_rejections_total",
                get(&self.admission_rejections),
                "counter",
            ),
        ] {
            let _ = writeln!(out, "# TYPE {name} {kind}\n{name} {value}");
        }
        for (name, reasons) in [
            ("listeners_disconnected_total", &self.listener_reasons),
            ("source_disconnects_total", &self.source_reasons),
        ] {
            let _ = writeln!(out, "# TYPE {name} counter");
            for reason in DisconnectReason::ALL {
                let _ = writeln!(
                    out,
                    "{name}{{reason=\"{}\"}} {}",
                    reason.label(),
                    get(&reasons[reason as usize])
                );
            }
        }
        let _ = writeln!(out, "# TYPE source_auth_duration_seconds histogram");
        let mut cumulative = 0;
        for (index, label) in ["0.0001", "0.0005", "0.001", "0.005", "0.01", "0.05", "0.1"]
            .iter()
            .enumerate()
        {
            cumulative += get(&self.auth_buckets[index]);
            let _ = writeln!(
                out,
                "source_auth_duration_seconds_bucket{{le=\"{label}\"}} {cumulative}"
            );
        }
        let _ = writeln!(
            out,
            "source_auth_duration_seconds_bucket{{le=\"+Inf\"}} {}\nsource_auth_duration_seconds_count {}\nsource_auth_duration_seconds_sum {}",
            get(&self.auth_count),
            get(&self.auth_count),
            get(&self.auth_sum_us) as f64 / 1_000_000.0
        );
        out
    }
}
