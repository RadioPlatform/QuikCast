# Operational stats and observability

Quikcast exposes bounded runtime operations through authenticated management JSON,
private Prometheus metrics and structured lifecycle logs. This milestone changes no
media delivery, retention, failover or admission policy. No event history, analytics,
periodic per-stream timer, request-time file access or global media counter lock is added.

## Inspecting the runtime

Use a management Bearer token on the existing admin listener. `/api/stats` gives
process uptime, lifecycle state, sources/listeners, bytes, denial counts and HLS/relay
summaries. `/api/mounts` and `/api/mounts/<path>` provide per-serving-mount detail.
`/api/sources/<path>` returns the current source or null. `/api/listeners?mount=...`
retains bounded pagination; `/api/listeners/<id>` inspects a live listener only.
`/api/relays/<path>` and `/api/hls/<stream>/renditions/<rendition>` expose adapter state.
The existing API and routes are preserved; fields added here are additive.

The actual server and mount schemas are captured in
`evidence/observability/active-snapshot.json`. The machine-readable field inventories
in `evidence/observability/schemas.json` list every field, including nested snapshots.
These are evidence examples, not transactionally consistent snapshots or persisted stats.

### Server schema

`/api/stats` preserves `uptime_ms`, configured/active mounts, active sources/listeners,
connections/handshakes, source/listener connection totals, fallback admissions,
`bytes_ingested_total`, combined `bytes_served_total`, slow consumers, generic auth,
admission/drain rejections, HLS requests/segments served/conflicts/uploads and the
nested `relays` and `hls` summaries.

New fields are `started_since`, `state`, the two bounded reason maps
`source_disconnects_total` and `listener_disconnects_total`, `source_auth_denials_total`,
`source_acl_denials_total`, `source_conflicts_total`, `listener_acl_denials_total`,
`listener_signed_auth_denials_total`, `hls_signed_auth_denials_total`,
`listener_body_bytes_sent_total`, `listener_media_bytes_sent_total`,
`listener_icy_bytes_sent_total`, `hls_ingest_bytes_total`, `hls_body_bytes_sent_total`,
`hls_initializations_accepted_total`, `hls_segments_accepted_total`,
`hls_publications_total`, `hls_rejections_total`, `hls_get_responses_total`,
`hls_head_responses_total`, `hls_partial_responses_total`,
`hls_not_modified_responses_total` and `hls_range_rejections_total`.

The relay summary adds `failovers_total`, `upstream_failures_total`, and
`cycles_exhausted_total` to configured/connecting/connected/backoff/stopped counts
and existing attempt, connection, reconnect, failure, body/audio byte and metadata
rejection totals. The HLS summary adds `object_count` and
`remaining_allocation_bytes` to stream/rendition counts, `retained_bytes`, allocation
reservation/budget and maximum uploads.

### Mount and source schema

Mounts preserve path, fallback, sanitized listener auth and access/source-access
policy summaries, current source, active listeners, configured optional listener
limit, ingested/served totals and admission lifecycle state. New fields are
`effective_listener_limit`, `remaining_listener_capacity`,
`source_generations_started_total`, `listeners_accepted_total`,
`listeners_accepted_current_generation`, `last_source_disconnect_reason`,
`source_disconnects_total`, `listener_disconnects_total`,
`slow_consumer_disconnects_total`, and `relay` (null on direct mounts).
Remaining capacity is local serving-mount semaphore capacity; global capacity can
still reject an admission. An unset local limit uses the global listener limit.

A source preserves generation, legacy claim time/age, existing connection identity,
content type/format/codec, known audio properties, station metadata, bounded current
track/title revision, bytes_received and state. New fields are `connected_since`
(UTC activation time; null while connecting), `generation_age_ms` (monotonic elapsed
time since activation; null while connecting), and `ring` with `chunks`,
`retained_bytes`, `oldest_sequence`, `latest_sequence`. Ring sequences are null
when empty. No per-chunk metadata is exposed. Reconnect advances generation, resets
activation time and generation counters, and preserves mount-runtime totals.
`last_source_disconnect_reason` remains visible on the mount after the source is gone;
it describes the most recently released started generation, not the current source.

### Listener schema and fallback ownership

Live listener inspection retains id, mount, requested_mount, serving_mount,
generation, legacy connected_at/duration_ms, existing connection identity,
bytes_sent, ICY flag and connection state. `connected_since` adds UTC presentation.
No additional IP/user-agent information or disconnected listener records are kept.
A fallback listener belongs to the serving mount for count, acceptance and bytes;
the requested mount receives no duplicate resource charge. Existing listeners do
not migrate when the primary returns. Global totals reconcile after activity settles.

## Byte semantics

- Source `bytes_received`, mount `bytes_ingested`, and global/metric
  `bytes_ingested_total` count validated encoded bytes accepted into fanout.
  Native FLAC initialization and Ogg headers/pages count; HTTP headers, chunk framing,
  upstream ICY metadata, incomplete parser buffers and rejected media do not.
  A valid prefix accepted before a later failure still counts. This corrects the old
  generation/mount input-before-validation accounting to match global fanout accounting.
- Listener `bytes_sent`, mount `bytes_served`, global `listener_body_bytes_sent_total`
  and metric `bytes_served_total` count body bytes successfully accepted by the local
  socket, including late-join initialization and ICY blocks. `listener_media_bytes_sent_total`
  / `audio_bytes_served_total` exclude ICY; `listener_icy_bytes_sent_total` /
  `icy_metadata_bytes_served_total` count ICY blocks and empty markers separately.
  These count bytes emitted by Quikcast, without claiming receipt by the remote peer.
- HLS `hls_ingest_bytes_total` counts initialization/media upload bodies accepted
  into the store once; control JSON, rejected uploads and generated playlists do not count.
- HLS `hls_body_bytes_sent_total` / `hls_bytes_served_total` count successful object
  and playlist response bodies accepted by the local socket. A 206 counts only the
  selected range; HEAD, 304 and 416 have no body. Rejection/error response bodies
  are now excluded from this metric. Signed playlist expansion counts its actual body.
- API `bytes_served_total` combines continuous listener and HLS response bytes;
  the identically named legacy metric remains continuous-only. Use the explicit
  API byte fields to avoid ambiguity. Relay response_body/audio bytes describe
  upstream read/demux and may differ from validated source bytes while parsing buffers.

## Closed disconnect reasons

Source and listener reason maps reuse the existing nine-value enum:
`client_disconnected`, `source_disconnected`, `slow_consumer`, `write_stall`,
`shutdown`, `source_timeout`, `malformed_input`, `internal_fault`,
`administrative_disconnect`. Zero entries remain present. Sources usually report
source_disconnected for EOF or I/O disconnect, source_timeout, malformed_input,
shutdown or administrative_disconnect. Listeners usually report client_disconnected,
source_disconnected, slow_consumer, write_stall, shutdown or administrative_disconnect.
Transport closure and EOF cannot always be distinguished. Drain does not close
existing direct sources/listeners, so there is no invented server_drain reason.
Reasons are fixed categories, never raw exceptions. Slow-consumer mount counters,
global stats, metrics and DEBUG closure logs all refer to the same lease cleanup.

## Relays and HLS

Relay lifecycle remains `stopped`, `connecting`, `connected`, `backoff`.
Stopped reasons expose disabled, administrative stop, drain, shutdown or reload
suppression through existing fields. `connected_since` and `backoff_until` are
RFC3339 presentations of connected_at/next_retry_at; ages and retry_in_ms use
monotonic instants. Candidate indices remain zero-based and bounded by upstream_count.
A failover counts advancement to the next candidate, not manual reconnect or a
backoff cycle restart. Remote failures and exhausted cycles have separate totals.
Existing bounded last_failure/last_error categories are dns_failure, connect_failure,
tls_failure, connect_timeout, header_timeout, invalid_http_response,
upstream_authentication, upstream_status, unsupported_or_invalid_media,
invalid_framing, audio_timeout, upstream_eof, administrative_stop, cancelled,
capacity_exhausted, local_source_occupied, self_target, internal_failure.
No origin labels are added to metrics; origins in management remain sanitized.

HLS inspection preserves real format/container/codec, audio properties, generation,
playlist revision, current media sequence, advertised/retained segments,
initialization object/count, media object count, allocation budget/reservations and
legacy ingest/publication times. New rendition fields are `last_ingest_since`
(includes initialization uploads), `last_publication_since`, and `playlist_version`
(7 for fMP4, 3 for other current formats). Publication time counts rendition
publication, not master publication. HLS retained/stored payload bytes exclude
playlists, index/parser overhead and upload reservations. They shrink on removal
from the object maps, even if a held response still owns a segment backing.
Initialization objects remain in the map while dependent segments/responses keep
references, consistent with existing retention. Allocation reservations include held
backings and all budgeted overhead and can remain above stored bytes.
Global store object/byte gauges are maintained incrementally on accept/eviction;
management does not scan individual objects to compute byte totals.

## Time, reset and concurrency

New `*_since` / `backoff_until` fields use UTC RFC3339 milliseconds. Existing numeric
`*_at` fields remain Unix milliseconds for compatibility. Durations use monotonic
elapsed time; no per-second counter or periodic presentation timer is added.
Uptime begins at runtime construction, independently of source connections.
Totals are in-memory u64 counters using saturating increments. The existing global
listener admission counter retains checked reservation with a controlled sequence
exhaustion error at u64::MAX. Ownership gauges
retain bounded resource increment/decrement behavior. Existing admission generation/
sequence exhaustion remains a controlled error. Fields are race-safe but a whole
server snapshot can span concurrent changes; no transactional/global media lock exists.

All runtime totals reset on process restart. Generation totals reset on reconnect.
SIGHUP preserves mount/HLS runtimes and their counters; unchanged relay configuration
reuses the relay runtime. Changed relay configuration recreates its per-relay totals;
global relay counters persist. Failed reload commits nothing and resets nothing.
Observability continues updating during drain. No statistics are persisted.

## Logs and security

Source start/close INFO logs include mount, generation, bounded reason and close
payload bytes/duration. Normal listener closure stays DEBUG and adds emitted body
bytes to existing id, requested/serving mount, generation, reason and duration.
Sanitized relay connecting/stopped DEBUG transitions supplement existing
connect/failure/failover/exhaustion/backoff events. Listener admission stays DEBUG.
HLS adds INFO rendition registration and DEBUG publication/retirement summaries
and a bounded rejection category. Shutdown INFO
logs include aggregate source/listener/HLS byte totals without serializing runtime state.
No per-chunk logs or successful HLS GET INFO logs are added.

Management snapshots preserve existing redaction: no source/HLS/management passwords,
signing secrets, signatures, signed request URLs, secret file paths or relay embedded
credentials. Existing bounded ICY current metadata remains visible without history.
Auth/ACL totals are global fixed counters; no per-IP/country/session traffic history exists.

## Metric inventory

The private `/metrics` endpoint retains the existing fixed Prometheus inventory.
Every exported metric is listed below with type, meaning, labels and reset behavior.
No mount, IP, user-agent, URL, origin, listener/source/object id or codec labels exist.
Only the closed reason enum and fixed histogram boundaries create series.

- `uptime_seconds` — gauge; Monotonic time since runtime construction, in seconds. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `relay_cycles_exhausted_total` — counter; Ordered relay candidate cycles exhausted by remote failures. Labels: none. Reset: starts at 0 for a new runtime.
- `source_auth_denials_total` — counter; Direct continuous source credential denials; excludes management/metadata/HLS producer authentication. Labels: none. Reset: starts at 0 for a new runtime.
- `source_conflicts_total` — counter; Direct source admissions rejected due to an active generation or relay ownership. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_ingest_bytes_total` — counter; Encoded initialization and media segment upload body bytes successfully accepted into HLS object storage; excludes rejected uploads and control JSON. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_initializations_accepted_total` — counter; Accepted encoded HLS initialization objects. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_stored_objects` — gauge; Current encoded initialization plus media objects in the HLS object maps, including staged and retention-grace objects; excludes playlists. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `hls_stored_bytes` — gauge; Current encoded payload lengths in HLS object maps; excludes playlist, control and allocator overhead. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `hls_get_responses_total` — counter; Public HLS GET requests for which the HLS route generates a response, including errors and denials. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_head_responses_total` — counter; Public HLS HEAD requests for which the HLS route generates a response, including errors and denials. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_partial_responses_total` — counter; Public HLS responses with status 206, including HEAD ranges. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_not_modified_responses_total` — counter; Public HLS responses with status 304. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_range_rejections_total` — counter; Public HLS responses with status 416. Labels: none. Reset: starts at 0 for a new runtime.
- `config_reload_attempts_total` — counter; Configuration reload attempts. Labels: none. Reset: starts at 0 for a new runtime.
- `config_reload_successes_total` — counter; Committed configuration reloads. Labels: none. Reset: starts at 0 for a new runtime.
- `config_reload_failures_total` — counter; Failed configuration reloads. Labels: none. Reset: starts at 0 for a new runtime.
- `config_generation` — gauge; Current committed configuration generation, initially 1. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `source_access_denied_ip_total` — counter; Direct source admissions denied by source IP policy, before authentication. Labels: none. Reset: starts at 0 for a new runtime.
- `listener_signed_auth_denied_total` — counter; Continuous listener signed URL denials. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_signed_auth_denied_total` — counter; Public HLS signed URL denials. Labels: none. Reset: starts at 0 for a new runtime.
- `listener_access_denied_ip_total` — counter; Continuous listener admissions denied by IP policy. Labels: none. Reset: starts at 0 for a new runtime.
- `listener_access_denied_geo_total` — counter; Continuous listener admissions denied by country policy. Labels: none. Reset: starts at 0 for a new runtime.
- `listener_access_denied_user_agent_total` — counter; Continuous listener admissions denied by user-agent policy. Labels: none. Reset: starts at 0 for a new runtime.
- `fallback_listener_admissions_total` — counter; Accepted listeners whose requested and serving mounts differ. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_attempts_total` — counter; Relay upstream HTTP connection attempts. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_failovers_total` — counter; Advances to the next ordered upstream candidate after a remote failure. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_upstream_failures_total` — counter; Remote upstream failures; excludes local ownership/capacity/internal cancellation. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_connections_total` — counter; Relay-owned source generations successfully started. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_reconnects_total` — counter; Relay connections after the first connection in each relay runtime. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_failures_total` — counter; Relay attempt failures, including local ownership/capacity failures. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_response_body_bytes_total` — counter; Upstream HTTP response body bytes read, including upstream ICY metadata. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_audio_bytes_total` — counter; Encoded bytes extracted by relay ICY demux; may include incomplete media pending validation. Labels: none. Reset: starts at 0 for a new runtime.
- `relay_metadata_rejections_total` — counter; Invalid upstream ICY title blocks discarded. Labels: none. Reset: starts at 0 for a new runtime.
- `drain_rejections_total` — counter; Admissions rejected because the server is draining. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_requests_total` — counter; HLS public and producer requests routed to HLS. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_rejections_total` — counter; HLS error responses and rejected operations, including invalid ranges and signed auth. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_allocation_reserved_bytes` — gauge; Live HLS allocation reservations, including overhead, uploads, generated playlists and held responses. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `hls_active_uploads` — gauge; Currently admitted finite HLS uploads/mutations holding an upload guard. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `hls_segments_accepted_total` — counter; Accepted encoded HLS media segment objects. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_publications_total` — counter; Committed rendition playlist publications, including end publication; excludes master playlist revisions. Labels: none. Reset: starts at 0 for a new runtime.
- `hls_bytes_served_total` — counter; Successful public HLS object/playlist response body bytes accepted by the local socket; excludes headers, error bodies, HEAD, 304 and 416. Labels: none. Reset: starts at 0 for a new runtime.
- `active_sources` — gauge; Currently started source generations, both direct and relay-owned. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `active_mounts` — gauge; Compatibility alias of active_sources. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `active_listeners` — gauge; Live continuous listener leases, including fallback listeners once on their serving mount. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `ready` — gauge; 1 while accepting, 0 during drain/shutdown. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `listeners_connected_total` — counter; Successfully admitted continuous listener leases. Labels: none. Reset: starts at 0 for a new runtime.
- `source_connections_total` — counter; Successfully started continuous source generations. Labels: none. Reset: starts at 0 for a new runtime.
- `bytes_ingested_total` — counter; Validated encoded source bytes accepted into fanout, including codec initialization; excludes HTTP framing and relay ICY metadata. Labels: none. Reset: starts at 0 for a new runtime.
- `bytes_served_total` — counter; Continuous listener HTTP body bytes accepted by local socket, including initialization and ICY metadata; excludes HLS and headers. Labels: none. Reset: starts at 0 for a new runtime.
- `audio_bytes_served_total` — counter; Continuous listener encoded media and initialization bytes accepted by local socket; excludes ICY metadata. Labels: none. Reset: starts at 0 for a new runtime.
- `icy_metadata_bytes_served_total` — counter; Continuous listener ICY metadata block bytes accepted by local socket, including empty markers. Labels: none. Reset: starts at 0 for a new runtime.
- `retained_audio_allocation_bytes` — gauge; Live ring chunk backing allocations, including evicted chunks held by a response; excludes separate initialization/parser allocations. Labels: none. Reset: current runtime value; recomputed/initialized after restart.
- `slow_consumers_total` — counter; Continuous listeners closed with slow_consumer reason. Labels: none. Reset: starts at 0 for a new runtime.
- `metadata_updates_total` — counter; Changed direct-source and relay ICY metadata titles. Labels: none. Reset: starts at 0 for a new runtime.
- `errors_total` — counter; Connection/domain rejections accounted by shared error handling, excluding source ACL denials. Labels: none. Reset: starts at 0 for a new runtime.
- `logging_dropped_total` — counter; Log messages dropped by the bounded logging queue. Labels: none. Reset: starts at 0 for a new runtime.
- `admission_rejections_total` — counter; Shared admission rejections for drain, capacity, duplicate source, listener limit or failed authentication. Labels: none. Reset: starts at 0 for a new runtime.
- `listeners_disconnected_total` — counter; Closed continuous listener leases by the existing bounded disconnect reason. Labels: reason (the nine closed values). Reset: starts at 0 for a new runtime.
- `source_disconnects_total` — counter; Closed started continuous source generations by the existing bounded disconnect reason. Labels: reason (the nine closed values). Reset: starts at 0 for a new runtime.
- `source_auth_duration_seconds` — histogram; Credential evaluation latency only (not file reads/network authentication), with cumulative buckets and count/sum. Labels: le (0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, +Inf) on buckets only. Reset: starts at 0 for a new runtime.

New metrics are uptime_seconds, relay_cycles_exhausted_total, source_auth_denials_total,
source_conflicts_total, hls_ingest_bytes_total, hls_initializations_accepted_total,
hls_stored_objects, hls_stored_bytes, hls_get_responses_total, hls_head_responses_total,
hls_partial_responses_total, hls_not_modified_responses_total, hls_range_rejections_total.
All families now emit HELP text. Existing names/types/reason labels remain stable.
The HLS served byte metric is narrowed to successful object/playlist bodies.

## Validation

The full Rust suite includes exact source reconnect and buffered/rejected Ogg
accounting, listener/fallback count/bytes ownership, relay failover/exhaustion totals,
HLS initialization/segment ingest, stored-object eviction with held responses,
full/range/no-body response byte counts, fixed label inventory, timestamps and
saturating counters. Existing codec, ICY, ACL/proxy, signed-auth, HLS, reload,
drain/shutdown and concurrent tests remain included.

Run the bounded real-daemon proof with `python3 -B tools/proof/observability-smoke.py`.
It saves an active management/metrics snapshot, subsequent lifecycle stats, bounded
redacted lifecycle logs and a proof summary under `evidence/observability`.
The proof uses throwaway loopback sources/relay origins and validates direct/fallback
listeners, source reconnect, relay failover, HLS ingest/range/HEAD/304/416, ACL/auth
failures, successful and failed SIGHUP, slow consumer and updates during drain.
No production credentials or signed URLs are saved. This is functional validation,
without throughput measurement or capacity qualification.

Known limits: snapshots are not globally transactional; transport errors are not
perfectly classifiable; allocator reservation is not RSS; existing connection
identity privacy rules remain unchanged; no per-HLS-object serving history or
per-mount denial history is kept. A final response may outlive removal from a store
and retain backing memory while the store gauge has already decreased.

See [the completion review](observability-review.md) for validation totals and downloadable schema/evidence snapshots.
