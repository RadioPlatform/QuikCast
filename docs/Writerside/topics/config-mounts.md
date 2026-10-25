# Mounts, fallback and media limits

This page covers continuous mounts, dynamic sources, fallback routing and media limits.

## Continuous mounts {id="continuous-mounts"}

Each `[[mounts]]` defines one static source/listener path. Configure **1–64** mounts for continuous delivery. **Zero mounts is allowed with `[hls]` or usable global `[sources]` credentials**. An entirely empty server configuration rejects startup.

### `path`

Required. A unique, canonical path beginning with `/`, at most **2,048 bytes**. Names are case-sensitive. Allowed characters are ASCII letters/digits and `/ . _ - ~`. Nested paths such as `/stations/beef` are valid.

No root-only `/`, trailing slash, empty component (`//`), `.`/`..` component, spaces, Unicode names, query strings or percent-encoded alternatives are accepted as configured mount paths. The reserved roots `/api`, `/admin`, `/internal`, `/health`, `/metrics`, `/hls` and their descendants cannot be used as mounts. `/api-radio` is a different name and is not a descendant of `/api`.

The path extension does not select the codec. `/beef` may carry MP3; `/radio.mp3` is just a name. Source MIME and encoded media determine format. There is no per-mount codec, bitrate, station-title or content-type allowlist field.

### `fallback`

Default: **omitted**, no fallback. An exact configured canonical continuous mount path. Quikcast resolves the requested mount first, then its ordered fallback chain, with at most **eight mounts including the primary**. Unknown targets, self-reference, cycles, duplicate paths and excess depth reject startup before binding. HLS is excluded. See [Fallback mount configuration](#fallback-mount-configuration) below for the complete example, routing, limits and recovery behavior.

Fallback consumes the serving mount's listener permit and byte accounting, with one global listener permit. It does not consume the requested mount's permit or bypass capacity/drain errors. Compatible MP3 and AAC-LC listeners can move on source loss and automatically return when their originally requested mount recovers. Their HTTP connections and session identities are preserved when safe frame boundaries and destination capacity allow it. Other formats and unsafe seams retain normal disconnect behavior. See [live fallback limits](fallback-mounts.md#safe-live-transition-scope).

### `username`

Default: **`"source"`**. The local encoder/metadata Basic username. Bounds are described in [credentials](configuration.md#credentials-and-secret-files).

### `secret`, `secret_file`

Exactly one is required unless both are omitted to inherit the complete global `[sources]` credential (including its username). With an explicit mount secret, the mount username still defaults to `"source"`. `secret` is the literal password; `secret_file` names the password file loaded at startup and reload. No generated default password exists.

### `[mounts.access]`

Default: **omitted**. Optional nested listener policy with IP/CIDR, User-Agent and country allow/deny lists. It adds restrictions to the global `[access]` policy and applies to this requested URL before fallback resolution. Source credentials and resource limits remain separate. See [Listener access control](config-access.md#listener-access-control) for every field, examples and limits.

### `[mounts.source_access]`

Default: **omitted**. Optional IP-only restrictions on inbound encoder admission, separate from listener `[mounts.access]`. Supports `ip_allow` and `ip_deny` plus optional `ip_allow_file`/`ip_deny_file` list files, 10,000 entries each counting inline and file rules together; no global source ACL, UA or country fields. See [Source ingest IP access control](config-access.md#source-ingest-ip-access-control) for detailed fields, protocol/auth ordering, examples and exclusions.

### `listener_limit`

Default: **omitted**, inheriting `[limits].listeners_per_mount`. A positive number limits listeners on this mount and must not exceed `max_listeners`. **`0` removes the additional local cap**, but global listener/connection limits remain. An explicit override replaces the per-mount default; it is not the minimum of those two values.

```toml
[[mounts]]
path = "/beef"
secret_file = "beef-source"
listener_limit = 25

[[mounts]]
path = "/talk"
secret_file = "talk-source"
# Omitted: inherits listeners_per_mount.

[[mounts]]
path = "/uncapped-locally"
secret_file = "uncapped-source"
listener_limit = 0
```

Only one encoder/source generation owns a mount at a time. A second authenticated encoder is rejected; there is no takeover or priority field. Source termination ends its listeners; a fresh source is a new generation and players must reconnect. At most two retained generations are allowed per mount, counting active/closing generations referenced by listeners. Reconnect can reject temporarily if previous generation resources still occupy this bound.

Direct continuous sources accept `audio/mpeg` (MP3), `audio/aac` and `audio/aacp` (AAC ADTS), `audio/ogg` and `application/ogg` (supported Vorbis/Opus/Ogg FLAC mappings), and `audio/flac` (native FLAC). This is a bounded parser/mapping contract, not support for arbitrary Ogg codecs or arbitrary FLAC packaging. MIME aliases such as `audio/x-flac` are not configured.

MP3/AAC listeners can negotiate ICY track metadata. Ogg and native FLAC have no inserted ICY byte blocks. Station headers come from the source/upstream, and source-authenticated `/api/metadata` updates generation track state. These are not TOML station fields.

## Dynamic continuous-source mounts {id="dynamic-continuous-source-mounts"}

Dynamic mounts are optional and disabled by default. Omitting `[sources]` preserves existing configured-mount behavior. Enable authenticated encoders to publish directly to undeclared continuous-stream paths:

```toml
[sources]
allow_dynamic_mounts = true
username = "source"
secret_file = "/run/secrets/quikcast-source"

[sources.defaults]
name = "Quikcast Stream"
description = ""
genre = ""
url = ""
public = false
```

`username` defaults to `"source"`. Use exactly one of `secret` or `secret_file`, following the existing machine credential length, bounded file loading and relative-path rules. Enabling dynamic mounts without usable credentials rejects configuration. Credentials may also be supplied with `allow_dynamic_mounts = false` for configured-mount inheritance. A server with global credentials can have no `[[mounts]]`, including while dynamic creation is disabled.

Configured `[[mounts]]` always take precedence. An explicit mount secret uses that mount's username and credential; omitting both mount secret fields inherits the entire global credential. Configured source ACLs, listener authentication, limits, fallbacks and relay ownership remain authoritative.

An authenticated source connecting to `/dance` creates an ephemeral runtime mount. Listeners then use `GET /dance` and the normal generation, fanout and ICY pipeline. Source loss closes the generation normally. Once the source and listeners are gone, the runtime identity disappears; a later source may recreate it. Nothing is persisted or written to TOML, and daemon restart discards all dynamic identities. Management mount inspection includes `dynamic: true` for these identities and `dynamic: false` for configured mounts; source/listener inspection and disconnect controls use the existing endpoints.

All five defaults are optional and fall back independently. Source `ice-name`, `ice-description`, `ice-genre`, `ice-url` and `ice-public` override their corresponding defaults; omitted fields retain existing internal behavior. Defaults and merged metadata are bounded and validated as headers. These fields describe the station only: neither defaults nor encoder headers can configure limits, authentication, ACLs, fallback, HLS or relays.

Dynamic streams inherit `[limits].listeners_per_mount`, the global listener ceiling, global `[access]`, ring/join settings, connection/handshake admissions and deadlines. They have no mount-specific source ACL or invented fallback. There is currently no global source ACL. One source owns each mount; concurrent claims return the usual source conflict. Admission authenticates before allocating a mount/generation and rejects invalid admission before `100 Continue`.

The retained-audio budget first covers the existing static reservations and global listener reservations. Remaining capacity reserves two generations per dynamic runtime identity, capped by `max_connections`; exhausted capacity rejects admission. A reservation stays held while an old generation is referenced, even after its registry entry disappears. Enabling dynamic creation requires room for at least one identity; increase the normal retained-audio budget if necessary.

`[sources]` credentials, `allow_dynamic_mounts` and metadata defaults reload atomically on SIGHUP. Failed file loading or validation keeps the previous configuration. Rotation affects future admissions and metadata updates; connected sources retain their generation metadata. Disabling dynamic creation blocks future dynamic source admissions while existing generations and listeners continue normally. Updated metadata defaults apply to future generations.

For BUTT, select Icecast, host `127.0.0.1`, port `8000`, mount `/dance`, username `source`, and the secret-file contents as password. `/dance` needs no `[[mounts]]` entry. An equivalent external FFmpeg encoder can send a pre-encoded MP3 file continuously:

```sh
# Replace the illustrative password with the configured source credential.
ffmpeg -re -stream_loop -1 -i music.mp3 -c:a copy -content_type audio/mpeg \
  -f mp3 'icecast://source:EXAMPLE_GENERATED_PASSWORD@127.0.0.1:8000/dance'
```

Dynamic mounts support continuous streams only. HLS producers, authentication and storage remain independent; no continuous-to-HLS generation or transcoding is added. Relays remain explicitly configured and their outbound credentials do not inherit `[sources]`.

## Fallback mounts: configuration and behavior {id="fallback-mount-configuration"}

Set `fallback` on the mount listeners request. Its value is another configured continuous mount's exact `path`. The listener keeps its original URL; Quikcast attaches it internally to the first usable source in the chain, without an HTTP redirect.

### Complete development example

```toml
[limits]
max_listeners = 32
listeners_per_mount = 32

[[mounts]]
path = "/beef"
fallback = "/radio.mp3"
username = "source"
secret_file = "secrets/beef-source"
listener_limit = 2

[[mounts]]
path = "/radio.mp3"
fallback = "/last.mp3"
username = "source"
secret_file = "secrets/radio-source"
listener_limit = 2

[[mounts]]
path = "/last.mp3"
username = "source"
secret_file = "secrets/last-source"
listener_limit = 2
```

This declares `/beef -> /radio.mp3 -> /last.mp3`. For a single backup, omit `/radio.mp3`'s `fallback` line and the `/last.mp3` mount. For no fallback, omit the primary's `fallback` field. Keep any existing root, management, HLS and relay sections when adding these settings to your configuration; merge fields into an existing `[limits]` section rather than declaring it twice. Secret-file paths resolve relative to the TOML file; create the files with the machine-credential requirements described above.

Mount declarations do not generate audio. Connect an encoder or configure a relay for a mount to supply it. For example, an existing `[[relays]]` with `mount = "/radio.mp3"` makes that relay the backup source for `/beef`; fallback needs no relay-specific field. Dedicated relay mounts keep their normal encoder-admission restrictions.

### Routing and startup validation

After passing global and `/beef` listener access policy, each new GET for `/beef` tries these candidates in order:

1. `/beef`, if its source generation is streaming, uncancelled and initialized sufficiently for its format.
2. Otherwise `/radio.mp3`, under the same conditions.
3. Otherwise `/last.mp3`.
4. If none is usable, return **404 Mount unavailable**. There is no waiting for a source, and the public error does not disclose the chain.

A source that is Connecting or has incomplete Ogg/native FLAC initialization is not yet usable by a listener. A full usable mount returns the normal **503** capacity error; Quikcast does not try a later mount to bypass its limit. Drain and other errors do not trigger fallback.

Startup validates the entire graph before binding. Targets must be configured canonical continuous paths, using the same case-sensitive path rules as `path`. Unknown targets, self-reference, cycles, duplicate/ambiguous mount paths, noncanonical targets and chains longer than **eight mounts including the requested primary** reject startup. HLS paths cannot be fallback targets. Fallback changes can be applied with SIGHUP; mount-set changes require restart.

HEAD first evaluates global and requested-mount access policy, then follows the same availability order and reports the selected serving source's headers. It creates no listener, consumes no listener permit and does not increment fallback admissions. A later GET can select a different source if availability changes.

### Primary recovery and serving-source loss

If `/beef` is unavailable and a listener attaches to `/radio.mp3`, compatible MP3/AAC-LC listeners automatically return to `/beef` at a safe frame boundary after recovery. New requests also prefer the restored `/beef`. A request already preparing a usable backup can finish there even if the primary returns concurrently. See [fallback mounts](fallback-mounts.md) for codec and capacity limits.

If that serving `/radio.mp3` source disconnects, its connected listeners end normally. They are not moved to `/last.mp3` or a reconnected `/radio.mp3` generation. A player reconnecting to its original `/beef` URL resolves the chain afresh. Each candidate is attempted once per request; a candidate replaced during admission is skipped for that request, even if its replacement is now usable.

A source may connect to `/beef` normally while its listeners are being served by a backup. Fallback does not replace sources: a second source on an already occupied mount still receives **409 Source already connected**. During drain, existing fallback listeners continue under normal drain semantics and new listener admissions are rejected; shutdown closes them.

### Limits and reservation budgeting

The **serving mount** owns the listener permit, generation, ring references, active-listener count and body-byte accounting. A `/beef` request served by `/radio.mp3` consumes `/radio.mp3`'s local permit and one global listener permit; it consumes no `/beef` listener permit and is not counted twice. Direct and fallback listeners share the backup's cap. Global inbound connection and listener limits remain authoritative.

The development example sets the global listener maximum explicitly because startup reserves against `max_listeners`, even if each mount has a smaller `listener_limit`. Omitting `[limits]` inherits a global maximum of **10,000**, which can exceed the default retained-audio budget with multiple mounts. If startup reports `retained audio budget cannot cover admission reservations`, set a suitable `max_listeners` and ensure `listeners_per_mount` does not exceed it, or deliberately increase `retained_audio_budget` to cover your intended capacity. See [the reservation calculation](#continuous-resource-limits). Fallback bookkeeping reserves an additional **2,048 bytes per listener** for requested-mount identity.

### Actual format, metadata and inspection

Response Content-Type, station headers, initialization, track state and ICY behavior come from the actual serving generation. Mount extensions do not select formats: `/beef` can receive an Ogg backup even if its primary normally sends MP3. Quikcast does not convert audio; the player must support the serving format. MP3/AAC retain negotiated ICY insertion, while Ogg/native FLAC do not gain ICY byte blocks. Primary and backup metadata are not merged. Metadata updates still address the actual source's mount.

Authenticated mount inspection exposes `fallback` as the configured target or null. Listener inspection exposes `requested_mount` and `serving_mount`; the existing `mount` field remains the serving mount. `/api/listeners?mount=...` filters the serving registry, so inspect `/radio.mp3` to find `/beef` requests currently served there. Counts and bytes are attributed to the serving mount only.

Prometheus and `/api/stats` expose the fixed unlabeled `fallback_listener_admissions_total`, incremented once per successful fallback listener admission. Failed attempts, HEAD and direct-primary requests do not increment it. A structured admission log records requested mount, serving mount and generation.

See [the fallback guide](fallback-mounts.md) for configuration and playback behavior.

## Continuous resource limits {id="continuous-resource-limits"}

All fields below belong to `[limits]`. Omitted fields use the stated default. Bounds are admission/safety controls; they do not establish achievable throughput or production capacity.

### `ring_bytes`

Default: **4,194,304 bytes (4 MiB)**. Positive maximum retained encoded audio bytes per source-generation ring. There is no separate hard maximum in the validator; checked reservation arithmetic and `retained_audio_budget` must still accommodate it. A value causing arithmetic overflow or insufficient budget rejects startup.

Retention is also constrained by `ring_entries`. Media leaves the ring when either applicable bound is reached. Slow listeners that fall behind retained data terminate; rings are not unbounded queues and do not hold back healthy source publication.

### `ring_entries`

Default: **4,096**. Range **1–65,536**. Maximum ring entry slots per generation. Entries are bounded published media blocks, not necessarily one codec frame or one second each. Entry bookkeeping also consumes the admission reservation.

### `join_bytes`

Default: **65,536 bytes (64 KiB)**. Range **0 through `ring_bytes`**. Controls the retained audio window considered for a new listener. It is not a duration in milliseconds. Codec boundaries/initialization still decide the actual safe start; startup/readiness or safe-frame conditions can make a join unavailable or wait for an appropriate boundary. `0` requests joining at the current live position with the codec's required initialization/boundary rules; it does not disable format validation.

### `max_connections`

Default: **12,000**. Range **1–100,000**. Active inbound TCP connection cap on the public binding, including sources, continuous listeners, UI and public HLS HTTP connections. The loopback administrative binding has an independent fixed reserve of 32 connections, so public saturation cannot consume administrative admission. Total admitted inbound connections are bounded by `max_connections + 32`. Administrative accepts have priority when both listeners are ready. Outbound relay connections are governed separately by configured relay workers, not this inbound cap.

### `max_handshakes`

Default: **128**. Range **1 through `max_connections`**. Bounds concurrently pending initial request/header handshakes on the public binding. The administrative binding has an independent fixed reserve of 16 handshakes, giving a total bound of `max_handshakes + 16`. Both use the configured header deadline. With native `[tls]`, the TLS handshake also counts against this limit and `header_timeout_ms`; with an external TLS proxy it does not. Excess admission is refused rather than placed into an unlimited handshake queue.

### `max_listeners`

Default: **10,000**. Range **1 through `max_connections`**. Global cap on active continuous listener leases across mounts. HLS object requests use HTTP connection/resource accounting; they are not continuous listener leases. This value also participates in startup reservation calculation even when configured local caps are smaller.

### `listeners_per_mount`

Default: **10,000**. Range **0 through `max_listeners`**. Default continuous listener cap per mount. `0` means no additional local cap; the global cap still applies. A mount's explicit `listener_limit` replaces this default.

### `retained_audio_budget`

Default: **1,073,741,824 bytes (1 GiB)**. Must cover conservative continuous admission reservations. There is no independent fixed minimum/maximum: required size is calculated from mount count, two retained generations per mount, ring slots/bytes, ingress/metadata/parser staging, FLAC buffers and maximum listener-held references.

The current validator calculates:

```text
generation = ring_entries × ring_entry_reservation + ring_bytes
           + 16,384 + 8,192 + ICY_MAX_BLOCK + OGG_MAX_PAGE
           + 2 × OGG_MAX_HEADERS
           + flac_initialization_bytes + flac_frame_bytes + 16 + 2,048

listener = 2 × 16,384 + ICY_MAX_BLOCK
         + max(OGG_MAX_HEADERS, flac_initialization_bytes) + 4,096 + 2,048

required = 2 × mount_count × generation + max_listeners × listener
```

Current constants are `ICY_MAX_BLOCK = 1,041`, `OGG_MAX_PAGE = 65,307`, and `OGG_MAX_HEADERS = 65,536` bytes. `ring_entry_reservation = 2 × sizeof(Rust Entry) + 128`, so that component is build/architecture-dependent. All operations are checked for integer overflow. These are explicit accounting reservations, not an allocator/kernel/proxy/whole-process RSS guarantee.

The additional 2,048 bytes per listener reserve its retained requested-mount identity alongside the serving identity. This applies to direct and fallback listeners; a previously tight budget may need increasing. The formula includes FLAC allowances for each continuous generation even when the currently connected sources use MP3. Lower per-mount listener caps do not reduce its `max_listeners` term. Increasing mount count, ring capacities, global listeners or FLAC buffers can make an otherwise unchanged budget reject startup. HLS and relay-worker budgets are separate; they do not increase this budget implicitly.

### `relay_allocation_budget`

Default: **33,554,432 bytes (32 MiB)**. Must be at least **2,097,152 bytes × configured relay count**. At most 16 relays exist. Disabled relays count too. With zero relays, zero passes this particular reservation check. This is separate relay worker/DNS/HTTP/TLS staging admission accounting, not remote audio storage or a whole-process memory limit.

### `header_timeout_ms`

Default: **5,000 ms**. Range **1–3,600,000 ms**. Inbound request/header deadline. Applies to public/admin HTTP handling; a slow/incomplete header is refused. It is distinct from the relay's outbound header timeout.

### `source_timeout_ms`

Default: **10,000 ms**. Range **1–3,600,000 ms**. Direct continuous source body inactivity deadline. There is no total healthy stream duration limit. Relay audio progress uses its own `audio_timeout_ms`. HLS upload timing has separate fixed rules described below.

### `write_timeout_ms`

Default: **10,000 ms**. Range **1–3,600,000 ms**. Socket write-stall deadline, also used for bounded direct responses. An idle stream with no pending audio is not inherently a slow-reader violation; pending transport data that cannot progress is. This is not a maximum continuous listening duration.

### `shutdown_timeout_ms`

Default: **10,000 ms**. Range **1–3,600,000 ms**. Deadline for the supervised shutdown/join phase after cancellation. Remaining supervised connections are aborted when that phase reaches its deadline. This is not a drain duration or a guaranteed wall-clock bound for every surrounding OS/service-manager action.

## Native FLAC limits {id="native-flac-limits"}

These fields also belong to `[limits]` and affect continuous admission budgeting. They do not select FLAC as a mount's format and do not configure Ogg FLAC packet limits.

### `flac_initialization_bytes`

Default: **65,536 bytes (64 KiB)**. Range **42–262,144 bytes**. Total native FLAC initialization allowance: `fLaC` marker, all metadata block headers and payloads, including artwork/comments/seek tables. Oversized declared metadata fails the source's bounded initialization path. Increasing this value increases generation staging/cache and potentially listener-held initialization reservation.

### `flac_frame_bytes`

Default: **1,048,576 bytes (1 MiB)**. Range **16–4,194,304 bytes**. Maximum native FLAC frame staging allowance. The parser separately reserves **16 bytes** for successor-header lookahead. A frame that cannot be resolved within that bound fails locally. This is bytes per unresolved encoded frame, not a PCM/sample/block-size setting.

Native FLAC caches accepted initialization for each generation and starts late listeners at confirmed frame boundaries. It does not rewrite original tags, file duration/MD5 or seek tables for a midstream listener. Larger limits permit larger input envelopes; they do not enable arbitrary format changes, ID3-prefixed input or concatenated native files.

Ogg FLAC uses the shared Ogg initialization/page machinery and fixed mapping/packet bounds, including a 64 KiB initialization ceiling. Raising native FLAC limits does not enlarge those Ogg limits.

