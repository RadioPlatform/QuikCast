# Continuous fallback mounts

Fallback is internal routing for continuous HTTP listeners at admission and, for compatible framed streams, during playback. A player keeps its requested URL and receives the first usable continuous source generation in its configured chain. There is no redirect or wait for a source.

## Configure a chain

```toml
[limits]
max_listeners = 1000
listeners_per_mount = 1000

[[mounts]]
path = "/main"
fallback = "/backup"
secret_file = "secrets/main-source"

[[mounts]]
path = "/backup"
fallback = "/last"
secret_file = "secrets/backup-source"

[[mounts]]
path = "/last"
secret_file = "secrets/last-source"
```

`fallback` is optional and defaults to no fallback. Its value must exactly match another configured canonical continuous mount path. All existing path, credential and resource validation still applies. Unknown targets, self-reference, cycles, duplicate paths, noncanonical targets and chains longer than **eight mounts including the requested mount** reject startup before binding. HLS paths cannot be targets. SIGHUP can atomically replace the validated fallback graph over the existing mount set. New admissions and subsequent live migration attempts use the new graph. Live migration eligibility is enabled at admission for MP3/AAC listeners requesting a mount with a configured fallback; adding a fallback later requires those existing listeners to reconnect. Mount addition/removal and limits require restart. See [configuration reload](config-operations.md#atomic-configuration-reload).

The route is compiled once into an ordered list of mount references. On GET, Quikcast attempts each mount in order. A mount is usable only with a streaming, uncancelled generation and the initialization required by its media parser. A connecting source or incomplete Ogg/FLAC initialization permits fallback. If all candidates are unavailable, the existing **404 Mount unavailable** response contains no topology information. A full usable mount returns the normal capacity error; its limit does not cause routing to a later mount. Authentication errors, drain and other failures also do not cause fallback.

HEAD follows the same availability order and describes the serving source. It creates no listener lease, consumes no listener permit and records no fallback admission. It is a momentary metadata observation, not a guarantee that a subsequent GET will choose the same source.

## Ownership and recovery

A request for `/main` served by `/backup` records `requested_mount: "/main"` and `serving_mount: "/backup"`. The backup owns the listener generation, cursor, ring references, initialization, local listener permit, listener registry, active count and body-byte accounting. The requested mount supplies routing intent and consumes no listener permit. Global listener and connection caps remain authoritative; one listener consumes one global listener permit.

Compatible existing listeners move to the first usable destination in their original requested mount's chain when their serving source disconnects, including administrative source cancellation and relay source loss. When their originally requested mount recovers, they automatically return to it. Direct listeners on a fallback remain there. Failback checks use the existing connection monitor (50 ms ticks), including when the fallback is idle; they wait for a safe audio boundary and a ready destination. Intermediate mounts are used on source loss, but recovery of an intermediate mount alone does not pull a listener away from a still-working deeper fallback.

A move transfers the same record and per-mount permit under ordered registry locks. It retains the HTTP connection, global permit, opaque listener ID, connection start time, connection information, byte total and administrative cancellation token. The current generation field changes with the serving source. A migration does not increment global, per-mount or generation admission counters; active records and subsequent body-byte accounting belong to the destination. Destination capacity is checked before transfer: a full usable compatible target stops resolution, preserving the existing capacity policy. Administrative disconnect locks all serving registries in migration order so an ID cannot disappear between mount lookups.

No available compatible destination, an incomplete outgoing frame at EOF whose remaining bytes are unavailable, or exhausted destination capacity retains the ordinary source-disconnect behavior. Failed failback leaves the working fallback attached and can retry later. During drain existing streams continue, but migration and new admission are rejected; normal shutdown closes and cleans all sessions. Mount limits still require restart. No source replacement, suspension, priority, emergency policy or source stack is introduced.

Resolution observes mounts sequentially, not through an atomic graph snapshot. If a primary becomes usable after the request already selected a backup, that request can commit on the backup. Each candidate is attempted at most once. A candidate that disconnects or reconnects before commit is skipped for that request, even if its replacement is now usable; later requests can select the replacement. These rules bound work while preserving exact generation ownership.

## Format, headers and metadata

Mount names/extensions do not define formats. Fallback can cross continuous codecs. An MP3-named URL served by Ogg Opus advertises the serving source's actual Ogg MIME and sends its cached initialization and pages. Quikcast does not convert audio. Players must accept the actual response format; clients hard-coded to an extension or codec may need configuration or a reconnect-capable player. Automated tests verify MP3-to-MP3 and MP3-request-to-Ogg response behavior, not universal player compatibility.

The HTTP MIME and station headers remain those of the generation selected at admission, because the response head has already been sent. Live moves require the same supported media type. Track state follows the current serving generation; its first metadata block is refreshed after a move while the ICY byte interval remains unchanged. Initialization at admission comes from the selected generation. MP3/AAC ICY blocks follow that serving generation when requested by the client. Ogg/native FLAC do not gain ICY byte insertion through fallback. No primary station/track values are merged. Source-authenticated metadata updates and native source controls still address the actual source's mount; updates to an unavailable primary do not change backup metadata.

Relay mounts use these same generation semantics. `/main -> /relay -> /backup` requires no relay-specific routing: connected relay generations can serve requests, and unavailable relays permit the next candidate. Dedicated relay source ownership and operator stop/reconnect behavior remain unchanged. HLS stays independent.

## Inspect use

Authenticated mount snapshots include `fallback`, either its configured target or null. Listener snapshots add `requested_mount` and `serving_mount`; the existing `mount` field retains its serving-mount meaning. `/api/listeners?mount=...` filters the serving registry. Inspect the backup's listeners to find requests originally made to its primary. Per-mount bytes and active listeners are also attributed only to the serving mount.

`fallback_listener_admissions_total` is a fixed unlabeled counter in Prometheus and `/api/stats`, incremented once after successful fallback commit. Failed attempts, HEAD and direct-primary admissions do not increment it. One structured INFO event records requested mount, serving mount and generation per fallback admission; audio chunks add no routing logs. Listener close logs preserve both identities.

## Safe live transition scope

Live migration uses the existing ring cursor, generation watch subscription and one-frame transport flush gate. It adds constant-size header observation, not a queue, transcoder, background migration task or second streaming pipeline. An outstanding body frame must flush before the serving registry, generation, subscription and byte counter change. Old queued audio is discarded only at a complete encoded-frame boundary.

Supported transitions are conservatively matched MPEG Layer III MP3 (version, sample-rate index and channel mode) and MPEG-4 ADTS AAC-LC (profile, sample rate and channel configuration, one raw data block per ADTS frame). Bitrate and padding can vary. A destination must retain a confirmed frame boundary and a complete frame. MP3 must also expose a zero `main_data_begin` at the selected destination frame, so it does not require the previous source's bit reservoir. Matching MIME alone is insufficient.

AAC+ / HE-AAC, MPEG-2 ADTS, ADTS program-config-element channel layouts, multiple raw data blocks, Ogg Opus/Vorbis/FLAC, native FLAC and cross-codec live transitions are unsupported. In particular, Ogg headers, logical stream serials and granule positions, and native FLAC STREAMINFO, frame numbering and stream checksums cannot be replaced safely through the current generic byte pipeline. These formats retain ordinary generation disconnects and admission-time fallback. Encoders using implicit SBR/PS under an AAC-LC ADTS header must advertise `audio/aacp`; header inspection cannot prove their extension configuration. No universal player compatibility claim is made.

A source ending after part of a frame has already been emitted can move only if the remaining bytes needed to finish that frame are already held by the body; otherwise it closes normally. Unrecognized framing or changing codec parameters within a generation disables live moves for that response. A recovered source without a proven independent retained frame is not yet an eligible destination. Clients can still reconnect through normal admission fallback.

The fallback graph remains atomically published on reload; each move reads one current snapshot and synchronously validates/commits an exact destination generation under its admission lock. No locks span network I/O or await points. Source cancellation after commit is handled by the same next-poll resolution. Work is bounded by the validated eight-mount chain and retained ring entries.

HLS fallback/failback is a separate future feature. Source takeover, source priorities and health-based failover are also outside this implementation.
