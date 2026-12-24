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
    clock: ProcessClock,
    pub(crate) history: crate::history::History,
    pub(crate) events: std::sync::Arc<crate::events::Events>,
    pub(crate) config_reload_attempts: AtomicU64,
    pub(crate) config_reload_successes: AtomicU64,
    pub(crate) config_reload_failures: AtomicU64,
    pub(crate) config_generation: AtomicU64,
    pub(crate) source_access_denied_ip: AtomicU64,
    pub(crate) listener_signed_auth_denied: AtomicU64,
    pub(crate) listener_url_auth_denied: AtomicU64,
    pub(crate) hls_signed_auth_denied: AtomicU64,
    pub(crate) rules_evaluations: AtomicU64,
    pub(crate) rules_evaluation_nanoseconds: AtomicU64,
    pub(crate) rules_listener_denied: AtomicU64,
    pub(crate) rules_listener_banned: AtomicU64,
    pub(crate) rules_listener_sent: AtomicU64,
    pub(crate) rules_listener_limited: AtomicU64,
    pub(crate) rules_source_denied: AtomicU64,
    pub(crate) rules_logged: AtomicU64,
    pub(crate) rules_list_fetches: AtomicU64,
    pub(crate) rules_list_fetch_failures: AtomicU64,
    pub(crate) rules_list_rejected: AtomicU64,
    pub(crate) listener_access_denied_ip: AtomicU64,
    pub(crate) listener_access_denied_geo: AtomicU64,
    pub(crate) listener_access_denied_asn: AtomicU64,
    pub(crate) listener_banned: AtomicU64,
    pub(crate) listener_per_ip_rejected: AtomicU64,
    pub(crate) listener_link_revoked: AtomicU64,
    pub(crate) listener_access_denied_user_agent: AtomicU64,
    pub(crate) fallback_listener_admissions: AtomicU64,
    pub(crate) listeners_redirected: AtomicU64,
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
    pub(crate) accept_errors: AtomicU64,
    pub(crate) open_files: AtomicU64,
    pub(crate) open_files_limit: AtomicU64,
    pub(crate) drain_rejections: AtomicU64,
    pub(crate) relay_cycles_exhausted: AtomicU64,
    pub(crate) source_auth_denials: AtomicU64,
    pub(crate) source_conflicts: AtomicU64,
    pub(crate) hls_ingest_bytes: AtomicU64,
    pub(crate) hls_initializations: AtomicU64,
    pub(crate) hls_objects: AtomicU64,
    pub(crate) hls_stored_bytes: AtomicU64,
    pub(crate) hls_get_responses: AtomicU64,
    pub(crate) hls_head_responses: AtomicU64,
    pub(crate) hls_partial_responses: AtomicU64,
    pub(crate) hls_not_modified_responses: AtomicU64,
    pub(crate) hls_range_rejections: AtomicU64,
    listener_reasons: [AtomicU64; 11],
    source_reasons: [AtomicU64; 11],
    auth_buckets: [AtomicU64; 7],
    auth_count: AtomicU64,
    auth_sum_us: AtomicU64,
}

struct ProcessClock(std::time::Instant);
impl Default for ProcessClock {
    fn default() -> Self {
        Self(std::time::Instant::now())
    }
}

impl Metrics {
    pub(crate) fn rejected(&self, error: &Error) {
        // Source ACL accounting occurs at the shared pre-auth gate, independent of framing.
        if matches!(error, Error::SourceAccessDenied) {
            return;
        }
        crate::observability::add(&self.errors, 1);
        if matches!(error, Error::ServerDraining) {
            crate::observability::add(&self.drain_rejections, 1);
        }
        if matches!(error, Error::Unauthorized | Error::TooManyFailures(_)) {
            crate::observability::add(&self.authentication_failures, 1);
        }
        if matches!(error, Error::HlsConflict) {
            crate::observability::add(&self.hls_conflicts, 1);
        }
        if matches!(
            error,
            Error::ServerDraining
                | Error::CapacityExhausted
                | Error::ListenerLimitReached
                | Error::DuplicateSource
                | Error::Unauthorized
                | Error::TooManyFailures(_)
                | Error::BitrateLimit
        ) {
            crate::observability::add(&self.admission_rejections, 1);
        }
    }
    pub(crate) fn listener_closed(&self, reason: DisconnectReason) {
        self.active_listeners.fetch_sub(1, Ordering::Relaxed);
        crate::observability::add(&self.listener_reasons[reason as usize], 1);
    }
    pub(crate) fn source_closed(&self, reason: DisconnectReason) {
        self.active_sources.fetch_sub(1, Ordering::Relaxed);
        crate::observability::add(&self.source_reasons[reason as usize], 1);
    }
    pub(crate) fn auth_duration(&self, duration: Duration) {
        let us = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        for (index, upper) in [100, 500, 1000, 5000, 10000, 50000, 100000]
            .iter()
            .enumerate()
        {
            if us <= *upper {
                crate::observability::add(&self.auth_buckets[index], 1);
                break;
            }
        }
        crate::observability::add(&self.auth_count, 1);
        crate::observability::add(&self.auth_sum_us, us);
    }
    pub(crate) fn slow_consumers(&self) -> u64 {
        self.listener_reasons[DisconnectReason::SlowConsumer as usize].load(Ordering::Relaxed)
    }
    pub(crate) fn disconnect_totals(
        &self,
        source: bool,
    ) -> std::collections::BTreeMap<&'static str, u64> {
        let reasons = if source {
            &self.source_reasons
        } else {
            &self.listener_reasons
        };
        DisconnectReason::ALL
            .into_iter()
            .map(|r| (r.label(), reasons[r as usize].load(Ordering::Relaxed)))
            .collect()
    }
    pub fn render(&self, ready: bool) -> String {
        let get = |value: &AtomicU64| value.load(Ordering::Relaxed);
        let mut out = String::with_capacity(8192);
        let _ = writeln!(
            out,
            "# HELP uptime_seconds Monotonic runtime uptime in seconds.\n# TYPE uptime_seconds gauge\nuptime_seconds {}",
            self.clock.0.elapsed().as_secs_f64()
        );
        for (name, value, kind) in [
            (
                "relay_cycles_exhausted_total",
                get(&self.relay_cycles_exhausted),
                "counter",
            ),
            (
                "source_auth_denials_total",
                get(&self.source_auth_denials),
                "counter",
            ),
            (
                "source_conflicts_total",
                get(&self.source_conflicts),
                "counter",
            ),
            (
                "hls_ingest_bytes_total",
                get(&self.hls_ingest_bytes),
                "counter",
            ),
            (
                "hls_initializations_accepted_total",
                get(&self.hls_initializations),
                "counter",
            ),
            ("hls_stored_objects", get(&self.hls_objects), "gauge"),
            ("hls_stored_bytes", get(&self.hls_stored_bytes), "gauge"),
            (
                "hls_get_responses_total",
                get(&self.hls_get_responses),
                "counter",
            ),
            (
                "hls_head_responses_total",
                get(&self.hls_head_responses),
                "counter",
            ),
            (
                "hls_partial_responses_total",
                get(&self.hls_partial_responses),
                "counter",
            ),
            (
                "hls_not_modified_responses_total",
                get(&self.hls_not_modified_responses),
                "counter",
            ),
            (
                "hls_range_rejections_total",
                get(&self.hls_range_rejections),
                "counter",
            ),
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
                "listener_signed_auth_denied_total",
                get(&self.listener_signed_auth_denied),
                "counter",
            ),
            (
                "listener_url_auth_denied_total",
                get(&self.listener_url_auth_denied),
                "counter",
            ),
            (
                "hls_signed_auth_denied_total",
                get(&self.hls_signed_auth_denied),
                "counter",
            ),
            (
                "rules_evaluations_total",
                get(&self.rules_evaluations),
                "counter",
            ),
            (
                "rules_evaluation_nanoseconds_total",
                get(&self.rules_evaluation_nanoseconds),
                "counter",
            ),
            (
                "rules_listener_denied_total",
                get(&self.rules_listener_denied),
                "counter",
            ),
            (
                "rules_listener_banned_total",
                get(&self.rules_listener_banned),
                "counter",
            ),
            (
                "rules_listener_sent_total",
                get(&self.rules_listener_sent),
                "counter",
            ),
            (
                "rules_listener_limited_total",
                get(&self.rules_listener_limited),
                "counter",
            ),
            (
                "rules_source_denied_total",
                get(&self.rules_source_denied),
                "counter",
            ),
            ("rules_logged_total", get(&self.rules_logged), "counter"),
            (
                "rules_list_fetches_total",
                get(&self.rules_list_fetches),
                "counter",
            ),
            (
                "rules_list_fetch_failures_total",
                get(&self.rules_list_fetch_failures),
                "counter",
            ),
            (
                "rules_list_rejected_total",
                get(&self.rules_list_rejected),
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
                "listener_access_denied_asn_total",
                get(&self.listener_access_denied_asn),
                "counter",
            ),
            (
                "listener_banned_total",
                get(&self.listener_banned),
                "counter",
            ),
            (
                "listener_per_ip_rejected_total",
                get(&self.listener_per_ip_rejected),
                "counter",
            ),
            (
                "listener_link_revoked_total",
                get(&self.listener_link_revoked),
                "counter",
            ),
            (
                "listener_access_denied_user_agent_total",
                get(&self.listener_access_denied_user_agent),
                "counter",
            ),
            (
                "listeners_redirected_total",
                get(&self.listeners_redirected),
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
            ("accept_errors_total", get(&self.accept_errors), "counter"),
            ("open_files", get(&self.open_files), "gauge"),
            ("open_files_limit", get(&self.open_files_limit), "gauge"),
        ] {
            let help = name.replace('_', " ");
            let _ = writeln!(
                out,
                "# HELP {name} Runtime {help}.\n# TYPE {name} {kind}\n{name} {value}"
            );
        }
        for (name, reasons) in [
            ("listeners_disconnected_total", &self.listener_reasons),
            ("source_disconnects_total", &self.source_reasons),
        ] {
            let _ = writeln!(
                out,
                "# HELP {name} Closed lifecycle events by bounded reason.\n# TYPE {name} counter"
            );
            for reason in DisconnectReason::ALL {
                let _ = writeln!(
                    out,
                    "{name}{{reason=\"{}\"}} {}",
                    reason.label(),
                    get(&reasons[reason as usize])
                );
            }
        }
        let _ = writeln!(
            out,
            "# HELP source_auth_duration_seconds Source credential evaluation duration.\n# TYPE source_auth_duration_seconds histogram"
        );
        let mut cumulative = 0_u64;
        for (index, label) in ["0.0001", "0.0005", "0.001", "0.005", "0.01", "0.05", "0.1"]
            .iter()
            .enumerate()
        {
            cumulative = cumulative.saturating_add(get(&self.auth_buckets[index]));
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_inventory_and_bounded_reason_labels_survive_saturation() {
        let metrics = Metrics::default();
        metrics.auth_buckets[0].store(u64::MAX, Ordering::Relaxed);
        metrics.auth_buckets[1].store(1, Ordering::Relaxed);
        let text = metrics.render(true);
        assert!(
            text.contains(
                "source_auth_duration_seconds_bucket{le=\"0.0005\"} 18446744073709551615"
            )
        );
        for line in text.lines().filter(|line| line.contains('{')) {
            assert!(line.contains("{reason=") || line.contains("{le="));
        }
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("# TYPE "))
                .count(),
            80
        );
    }
}
