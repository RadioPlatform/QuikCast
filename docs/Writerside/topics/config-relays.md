# Continuous relay reference

This page covers continuous relay configuration.

## Continuous relays {id="continuous-relays"}

Every `[[relays]]` must reference a matching `[[mounts]]` path. At most **16** relays, with exactly one per unique local mount. A relay-owned mount cannot accept an external encoder even when its relay is stopped or `enabled = false`.

### `mount`

Required in practice; its omitted default is an empty string and startup rejects it. Must exactly match a configured continuous mount. It is the local listener URL path, not the upstream URL path.

### `url`, `urls`, `upstreams`: select exactly one

The legacy `url = "https://origin.example/live"` remains valid and is a one-candidate relay. All three selectors default to omitted. Exactly **one** must be present; mixed selectors, omitted selectors and empty lists reject the complete startup/reload candidate. `urls` and `upstreams` accept **1–8 ordered entries** per relay. Index **0** is the primary. Duplicate parsed endpoint URIs reject even if their credentials differ. URL validation and self-target checks apply to every entry, including inactive backups.

Use `urls` when candidates are anonymous or share the relay-level `username` and `secret_file`:

```toml
[[relays]]
mount = "/remote"
urls = [
  "https://primary.example/live.mp3",
  "https://backup.example/live.mp3",
  "https://third.example/live.aac",
]
# username = "shared-user"
# secret_file = "shared-upstream-password"
```

Use `upstreams` when each candidate needs independent credentials. Each entry either supplies both authentication fields or neither; candidates never inherit each other's credentials. Relay-level `username` and `secret_file` are optional with this syntax and act only as the default for entries that supply neither.

```toml
[[relays]]
mount = "/remote"
upstreams = [
  { url = "https://primary.example/live", username = "primary-user", secret_file = "primary-password" },
  { url = "https://backup.example/live", username = "backup-user", secret_file = "backup-password" },
  { url = "https://public.example/live" },
]
```

These snippets require a separately configured `/remote` mount with its own local credential. Secret paths, including structured-entry paths, resolve relative to the configuration file. With `upstreams`, relay-level `username`/`secret_file` are the default credentials for entries that set neither; an entry that sets its own credentials overrides them. Every selected entry uses an absolute **HTTP or HTTPS** continuous stream URL, at most **2,048 bytes**. Default ports are 80 and 443. Explicit port range is **1–65,535**. Hostname/IP syntax must pass the endpoint/TLS server-name validation; host length is at most 253 bytes. Bracket IPv6 URL literals correctly.

Queries are allowed when required by the upstream. Fragments, URL userinfo (`user:pass@host`), whitespace/non-ASCII graphic URL bytes, unsupported schemes and invalid ports reject. Supply upstream credentials separately. Upstream redirects need `max_redirects` below; otherwise configure the final stream URL. HLS playlist URLs are not continuous relay inputs.

Known self-targets matching local configured/actual bindings or resolved local addresses reject. Proxy-mediated/multi-server loops cannot be inferred completely; keep the topology acyclic. Remote private addresses are valid for intentional private origins.

### `username`, `secret_file`

Default: **both omitted**, meaning anonymous upstream access. Supply both for Basic authentication. Upstream usernames have the same 1–64 ASCII-graphic/no-colon constraint; upstream passwords have the different **1–512 ASCII-graphic-byte** constraint. The file resolves beside the config. There is no inline relay `secret` field. The local mount still needs its own local secret even for an anonymous remote origin.

```toml
[[mounts]]
path = "/remote"
secret_file = "remote-local-metadata"

[[relays]]
mount = "/remote"
url = "https://origin.example.com/live"
username = "remote-user"
secret_file = "origin-password"
```

### `enabled`

Default: **`true`**. Whether the relay should run at process startup. `false` starts it stopped; native management can start it later. Runtime stop/start intent is volatile. Restart re-applies this static value. A stopped relay still reserves its dedicated mount and worker-budget allowance.

### `connect_timeout_ms`

Default: **10,000 ms**. Range **1–3,600,000 ms**. One overall outbound deadline covering DNS lookup, bounded sequential address connection attempts and TLS handshake. It is not a separate allowance for each resolved address.

### `header_timeout_ms`

Default: **5,000 ms**. Range **1–3,600,000 ms**. Deadline for the outbound request/response-header exchange after connection. Independent of `[limits].header_timeout_ms`.

### `audio_timeout_ms`

Default: **10,000 ms**. Range **1–3,600,000 ms**. Inactivity deadline measured by encoded audio progress. Metadata/body traffic alone cannot indefinitely keep a stalled audio attempt alive. A healthy relay has no total connection-duration limit.

### `initial_backoff_ms`

Default: **1,000 ms**. Range **1–3,600,000 ms**, and must not exceed `max_backoff_ms`. Initial retry delay after the last candidate fails, or after a local ownership/capacity failure. Remote failures before the last candidate immediately try the next entry after cleanup.

### `max_backoff_ms`

Default: **60,000 ms**. Range **1–3,600,000 ms**. Retry-delay ceiling. Nominal delays double after exhausted cycles/local retry waits until capped; jitter is also clamped within initial/max bounds.

### `stable_connection_ms`

Default: **30,000 ms**. Range **1–3,600,000 ms**. Connection lifetime that qualifies an attempt as stable and resets nominal backoff for a later failure. Brief connect/disconnect cycles do not repeatedly reset to the fastest retry delay.

### `jitter_percent`

Default: **20**. Range **0–50**. Retry-delay variation around the nominal delay, still bounded by initial/max. `0` removes variation. This is a percentage integer, not `0.2` or a string.

### `max_redirects`

Default: **0** (disabled). Range **0–8**. Follows upstream `301`/`302`/`303`/`307`/`308` redirects, at most this many hops per attempt. `0` preserves the historical behavior: any redirect fails the attempt with its 3xx status. Absolute HTTP/HTTPS targets reuse the configured-URL validation; absolute-path and scheme-relative targets resolve against the requesting origin. Bare relative paths, other schemes and embedded credentials fail the attempt as `redirect_failure` instead of guessing a destination. Credentials are never forwarded across origins: the first scheme/host/port change drops `Authorization` for the rest of the chain. Loops and exhausted budgets also report `redirect_failure` and participate in normal failover/backoff. Each hop reuses the connect/header deadlines and re-runs the self-target guard. Changing this value restarts the relay worker on SIGHUP like other relay fields.

```toml
[[relays]]
mount = "/boxradio"
url = "https://stream.zeno.fm/x5bwgjxv68xvv"
max_redirects = 3
```

### Ordered sticky failover and failure classification

Startup and explicit `POST /api/relays/MOUNT` begin at the primary, index 0. A remote failure advances to the next entry immediately **after** the previous attempt's response body, source lease, parser, cancellation scope and transport/DNS driver tasks have been released and joined. A candidate is not given a separate intermediate backoff; connect/header/audio deadlines still bound each attempt. An exhausted list schedules the existing jittered exponential delay, then starts at index 0. A stable connection resets nominal delay when its attempt ends; brief successes do not defeat backoff. One-candidate relays retain their existing retry behavior.

Remote failures include DNS, TCP/connect deadlines, TLS handshake/verification, header deadlines, non-200 status (including 401/403), malformed headers, unsupported media, invalid HTTP/ICY/media framing, source parser/initialization failure, EOF/reset and encoded-audio inactivity. A 401 on the primary can therefore select an independently authenticated backup. Certificate verification remains mandatory. Invalid optional ICY text alone is rejected/counts metadata errors and does not force failover.

Local mount ownership conflict (`local_source_occupied`), source allocation/capacity exhaustion and internal state failures do not select a different remote candidate or increment the remote-failure metric. They retry the same candidate with bounded backoff. Operator stop, source deletion, control cancellation, reload retirement, drain and shutdown suppress failover. A local encoder admitted before a reload adds a relay keeps its lease; the relay cannot evict it by cycling through backups.

Every admitted replacement starts a fresh source generation. Existing listeners close with the previous generation and must reconnect. MP3/AAC/Ogg candidates may use different supported formats; the next listener sees that generation's MIME, initialization headers, station/track metadata and media history. Prior metadata and Ogg headers never carry across the boundary. Normal codec readiness still applies: accepting a socket or HTTP 200 does not bypass parsing or Ogg initialization. Mount fallback routing is independent: a new listener request can resolve to a configured fallback while the relay mount is unavailable; it does not choose an upstream or migrate a live listener.

Eight entries still reserve **one 2 MiB worker**, not eight workers. Only the selected attempt owns a connection/body/parser/generation. There are no preconnections, probing tasks or parallel retries. The 16-relay, 128 KiB TOML, source/media budgets and existing transport buffer/task limits remain unchanged.

### Relay wire, metadata and TLS behavior

Only successful HTTP status 200 continuous audio responses are admitted. Remote errors/HTML/compression/untrusted framing fail that relay locally, as do redirects when `max_redirects` is `0` and redirect loops, exhausted budgets or invalid targets when it is enabled. Legacy `ICY 200 OK` status syntax is not accepted. HTTP/HTTPS relays have separate transport/parser bounds; native `audio/flac` is explicitly rejected on relay response admission. Ogg payloads use the shared current parser, but recent Ogg FLAC source implementation is not evidence of a separately qualified Ogg FLAC relay/client deployment; do not infer new interoperability guarantees from it.

Outbound HTTPS verifies certificate chain and hostname/IP using bundled WebPKI roots. There are no config fields for disabling verification, a custom/private CA bundle, client certificates or TLS versions. This concerns outbound relay connections only; inbound HTTPS for your listeners is configured separately with [`[tls]`](configuration-reference.md#tls).

Relays request identity content encoding and ICY metadata. Valid remote MP3/AAC metadata is separated from audio, normalized and serialized anew for local listeners. Ogg metadata stays in-band. Bad optional station/text metadata is ignored or counted; corrupt framing/truncated ICY ends the attempt rather than guessing audio boundaries.

Each relay has one supervised active attempt and bounded retry. When an attempt ends, its source generation and listeners end. A later connection starts a fresh generation; listeners reconnect. Mount fallback can route a new request to another configured continuous mount while this relay is unavailable. Each remote failure tries the next configured candidate in order; after the last candidate fails, the relay waits for bounded exponential backoff and starts a new cycle at index 0. A working backup remains selected until it fails or an explicit reconnect/reload replaces it. There are no background primary probes, automatic failback, simultaneous connections or warm backups. Continuous listeners can independently use configured mount fallback and safe automatic failback as described in [fallback mounts](fallback-mounts.md); this does not change upstream relay selection.

Native relay operations on the admin binding use the management Bearer token:

- `GET /api/relays`: inspect all configured relays.
- `GET /api/relays/radio.mp3`: inspect this relay.
- `DELETE /api/relays/radio.mp3`: stop and suppress retry.
- `POST /api/relays/radio.mp3`: start/reconnect asynchronously.
- Add `?revision=N` to POST/DELETE for a control-revision guard; stale guards return 409.

Native source deletion on a relay-owned source also suppresses automatic retry. Drain prevents new attempts/reconnects but preserves an already connected generation until it fails or shutdown occurs. See [the full relay contract](continuous-relays.md) for metadata/DNS/framing details and error categories.

