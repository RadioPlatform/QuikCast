# Operational stats completion review

Completed on 9 October 2026. The implementation extends existing runtime management,
metrics and structured lifecycle logs. Media/admission/failover/retention behavior
remains unchanged. No next feature was started.

1. **Server schema:** every field of `/api/stats`, including nested relay/HLS summaries,
   is recorded in `evidence/observability/schemas.json` under `server_stats`; an actual
   response is in `active-snapshot.json`. It includes uptime/state, source/listener
   counts/totals, separate byte counters, reason maps, auth/ACL denials and HLS responses.
2. **Mount schema:** `schemas.json` under `mount`; source, policies, local capacity,
   lifecycle totals/reasons, generation listener acceptance, bytes and optional relay.
3. **Source fields:** generation, activation `connected_since`, monotonic
   `generation_age_ms`, accepted payload `bytes_received`, content/codec/properties,
   bounded current ICY title and ring summary. Legacy fields remain.
4. **Source bytes:** encoded bytes accepted into fanout, including codec initialization;
   excludes HTTP framing, ICY metadata removed by relay demux, incomplete buffers and
   rejected media. Accepted prefixes still count. Generation/mount/global totals agree.
5. **Source reasons:** existing closed enum: client_disconnected, source_disconnected,
   slow_consumer, write_stall, shutdown, source_timeout, malformed_input, internal_fault,
   administrative_disconnect. Source EOF/I/O usually maps to source_disconnected.
6. **Listener fields:** id, requested/serving mount, generation, connected_since,
   duration, bytes_sent, existing connection identity, ICY flag and state.
7. **Listener bytes:** successful local socket body writes, including initialization
   and ICY; separate global encoded-media and ICY totals. No remote receipt guarantee.
8. **Listener reasons:** same closed nine-value enum. Normal transport closure maps
   to client_disconnected; generation end to source_disconnected. No false precision.
9. **Slow consumers:** serving-mount reason/counter, global reason/counter and DEBUG
   closure summaries reconcile; both existing socket tests and live daemon proof pass.
10. **Fallback accounting:** serving mount owns lease counts, accepted totals and bytes
    exactly once; requested mount remains identity/policy only. Existing listeners stay
    on their original serving generation when the primary returns.
11. **Relay states:** stopped, connecting, connected, backoff; stopped_reason preserves
    administrative/drain/shutdown/configuration suppression. Existing state names stay.
12. **Relay totals/reasons:** per-runtime and global failovers, remote upstream failures,
    exhausted cycles; bounded existing failure labels, sanitized candidate origin,
    connected_since and backoff_until. Manual reconnect is not a failover.
13. **HLS fields:** real format/codec/properties, generation/revision, playlist version,
    sequence, initialization/media object counts, stored payload/allocated bytes,
    budgets, ingest/publication timestamps. No guessed codec data.
14. **HLS accounting:** accepted encoded initialization/media upload bodies once;
    successful public response writes count actual full/range bodies. HEAD/304/416
    and error bodies add none. Store gauges shrink at map eviction, while allocation
    charges can remain held by responses/dependencies. Playlists/overhead are excluded
    from store payload gauges and included where appropriate in allocation reservations.
15. **Auth/ACL:** distinct continuous/HLS signed denials, direct-source auth/conflict/IP
    denials and aggregate listener ACL denials; fixed server-wide counters, no IP history.
16. **Metrics:** 13 new families; 60 total documented families, all with HELP/TYPE.
    New families cover uptime, source auth/conflicts, relay cycles, HLS ingestion,
    initialization, store gauges and public method/status counts. HLS served bytes now
    exclude error bodies; names/types and existing reason labels are retained.
17. **Cardinality:** unlabeled aggregates except nine closed reason values and fixed
    authentication histogram bucket boundaries. No mount/origin/identity/object labels.
18. **Logs:** source close bytes/duration at INFO, listener admission/close at DEBUG,
    sanitized relay connecting/stopped transitions, HLS registration and bounded
    publication/retirement/rejection summaries, final aggregate shutdown bytes.
19. **Time:** new UTC RFC3339 millisecond timestamps; legacy Unix-ms fields preserved.
    Durations use monotonic instants; no periodic uptime update task exists.
20. **Reset:** process/runtime totals reset at restart, generation totals at reconnect;
    counters saturate except existing checked listener admission reservation semantics.
    No disk statistics persistence or event history is added.
21. **SIGHUP:** unchanged mount/HLS/relay runtimes preserve counters. Changed relay
    configuration recreates per-relay totals, preserving globals. Failed reload changes
    nothing. Live proof validates successful ACL reload and failed parse preservation.
22. **Tests:** 208 passing (125 unit, 9 HLS, 24 relay, 6 reload, 44 streaming), including
    5 new tests and expanded fallback/relay/retention assertions. Final helper and
    administrative cleanup race checks also pass. Strict Clippy, fmt and diff checks pass.
23. **Live evidence:** `evidence/observability/proof.json`, active management/metrics,
    lifecycle stats/logs, schemas and validation manifests. Three listeners emitted
    12,288 bytes from 4,096 direct source bytes; HLS accepted 25,416 bytes and emitted
    24,661 bytes for one full segment plus 10 range bytes. Relay source bytes are also
    present in the simultaneous snapshot. Failover, reconnect, denials, slow consumer,
    SIGHUP and drain were exercised. Secrets/signed URLs are absent from saved evidence.
24. **Documentation:** operator observability guide, metric inventory, management API
    cross-reference, README/proof instructions, this review and bundled Writerside
    downloads. Saved code/test/binary hashes identify the validated implementation.
25. **Limits:** snapshots are individually valid but not globally transactional; socket
    writes do not certify peer receipt; reason precision follows existing transport;
    store bytes differ from live backing allocation/RSS. No historical analytics or UI.
26. **Next recommendation:** deployment/operator runbook qualification and a supported
    client compatibility review, selected explicitly as a separate milestone. No
    optimization, capacity testing, per-mount drain, aliases or integration was started.

Read [Operational stats and observability](observability.md) for full field semantics
and every metric definition.

Validation summary: <resource src="evidence--observability--validation.json"/>

Schema inventory: <resource src="evidence--observability--schemas.json"/>

Active snapshot: <resource src="evidence--observability--active-snapshot.json"/>

Live proof: <resource src="evidence--observability--proof.json"/>

Metrics: <resource src="evidence--observability--active-metrics.prom"/>
