# Operations: reload, drain and troubleshooting

This page covers management, TLS, configuration reload, drain and troubleshooting.

## Management, health and metrics {id="management-health-and-metrics"}

`[management]` has only two accepted keys:

### `token`

Optional inline Bearer token. Exactly one of this and `token_file` is necessary if `[management]` is present. **32–512 ASCII graphic bytes** with no whitespace. No default token exists.

### `token_file`

Optional path to the generated Bearer token; resolves beside the config and strips one final LF/CRLF. Exactly one of this and `token` must be provided. Editing the file rotates the token only after a successful SIGHUP reload or restart.

The native `/api` routes require `Authorization: Bearer TOKEN` on the admin binding. Source/HLS Basic credentials do not authorize them. Health/metrics remain private-binding routes without native Bearer authentication. HLS producer routes use their separate Basic credential and do not require `[management]` to be enabled.

With a file-based token, an interactive curl check can keep the token out of command arguments by reading headers from stdin:

```sh
{ printf 'Authorization: Bearer '; cat secrets/local-example/management-token; } |
  curl --fail --silent --show-error --header @- \
    http://127.0.0.1:9090/api/server
```

Examples above assume the generated LF-terminated file. Protect shell traces/logs; do not run credential commands with shell tracing enabled.

Useful private routes include `/api/server`, `/api/stats`, `/api/mounts`, `/api/sources/beef`, `/api/listeners?mount=%2Fbeef`, `/api/relays`, `/api/hls`, `/health/live`, `/health/ready`, and `/metrics`. Native API snapshots do not provide arbitrary config editing or relay URL creation. See [the management API reference](management-api.md) for request methods, pagination, identities and revision guards.

Readiness means configuration/bindings are serving and the server accepts new work. It does not require a live encoder, healthy relay, or an HLS publication. Source/listener/relay identities and counters are ephemeral. Native management has no privileged connection reservation when inbound capacity is saturated.

## TLS, reverse proxies and forwarded addresses {id="tls-reverse-proxies-and-forwarded-addresses"}

Quikcast can terminate TLS itself with the [`[tls]` table](configuration.md#tls), or you can terminate it in an external proxy. When a proxy terminates TLS, keep Quikcast's public upstream bound to loopback when the proxy shares its host; keep the admin binding separate. Do not send a public catch-all proxy to `admin_listen`.

For an HTTP proxy, source uploads and listener responses require buffering disabled, stream caching disabled and suitable long activity timeouts. The local Nginx rehearsal used the following directives:

```nginx
proxy_http_version 1.1;
proxy_set_header Host $host;
proxy_set_header Connection "";
proxy_set_header X-Forwarded-For $remote_addr;
proxy_request_buffering off;
proxy_buffering off;
proxy_cache off;
proxy_read_timeout 1h;
proxy_send_timeout 1h;
```

Expose explicit continuous mount locations and public `/hls/` delivery. Keep management `/api` routes, `/internal`, `/health` and `/metrics` outside public forwarding. The exception is `/api/metadata`: it is an authenticated **source** metadata operation on the streaming listener, distinct from the private management API. Only forward this exact path if the encoder's metadata workflow requires it. Do not describe it as an unauthenticated administration console.

Set upload body-size policy deliberately: an endless source is not a small finite file upload. The rehearsal's streaming location used `client_max_body_size 0`. This is an external Nginx setting, not a Quikcast config key.

Nginx's proxy and certificate directives are documented in its [proxy module](https://nginx.org/en/docs/http/ngx_http_proxy_module.html) and [TLS module](https://nginx.org/en/docs/http/ngx_http_ssl_module.html). Our test used an isolated config and explicitly trusted temporary certificate. It did not configure a production certificate/domain or install system trust.

HTTP chunked PUT was validated through the proxy. A legacy `SOURCE` method or unframed encoder handshake is not automatically supported by an HTTP proxy that accepts ordinary HTTP only. Check actual BUTT/Liquidsoap behavior through the intended path; where necessary, use a properly configured TCP/TLS transport rather than inferring compatibility from HTTP PUT. Native inbound TLS and PROXY protocol are available (`[tls]`, `trusted_proxies.proxy_protocol`); prefer them over an HTTP proxy for legacy `SOURCE` encoders.

A verified direct Cloudflare provider peer can supply `CF-Connecting-IP` as described above. Otherwise, `X-Forwarded-For` influences client-IP inspection only when the immediate socket peer matches the prepared manual or provider networks; untrusted peers cannot override their client IP. Header bounds: exactly one field, at most **1,024 bytes**, at most **16** comma-separated plain IP addresses. Invalid, empty, oversized, duplicate or port-bearing values fall back to the socket peer.

For trusted peers, walk the chain from right to left while the current hop is trusted, stopping at the first untrusted address. IPv4-mapped IPv6 peers and forwarded hops normalize to IPv4, so an IPv4 CIDR also matches the equivalent mapped address. The canonical resolved identity is used for inspection and listener IP/country policy. No `Forwarded` or `X-Real-IP` interpretation exists. PROXY protocol is honoured only when `trusted_proxies.proxy_protocol` is enabled, and then takes the place of the socket peer before these rules run. Configure the proxy to replace hostile incoming XFF or append the actual peer appropriately; broad trust networks can create spoofed inspection identities.

## Atomic configuration reload {id="atomic-configuration-reload"}

On Unix, send **SIGHUP to the Quikcast daemon process** to reread the configuration used at startup:

```sh
kill -HUP <quikcast-pid>
```

When developing with `cargo run --locked -- --config secrets/dev/quikcast.toml`, target the running `quikcast` child PID. Sending the signal to the Cargo parent is not the reload interface. To find the child, inspect `ps -eo pid,ppid,args` locally and select the exact instance/configuration you intend to reload.

The daemon retains the **canonical absolute startup configuration path**. Relative secret-file and MMDB paths resolve beside that file on every load. Moving the file or retargeting the original symlink does not change the retained path. Stage a complete replacement and atomically rename it onto the retained path when deploying an update; avoid exposing an incomplete file during reload. `QUIKCAST_CONFIG` and `--config` select the path only at startup. The startup `QUIKCAST_LOG` override remains fixed across reloads; changing the environment of a different shell cannot change a running process.

A file edit alone has no effect. There is no file watcher, HTTP reload endpoint or additional CLI reload command. Non-Unix builds expose no operating-system signal equivalent. Embedders can use `Server::from_path`, `reload_handle()` and `ReloadHandle::reload()`; `Server::new(Config)` has no retained file path and rejects file reload requests.

### Preparation, commit and failure

Reload performs a bounded TOML read, the normal startup validation, comparison of restart-required settings, fresh credential-file reads, fresh MMDB loading/verification, compilation of all ACLs, complete fallback-graph validation and local relay preparation. It does not contact relay upstreams during preparation. An offline upstream therefore does not prevent a valid reload from committing.

All new admission data is published through **one immutable snapshot replacement**. Each HTTP request captures a snapshot after its headers have been parsed. Its trusted-proxy interpretation, listener/source policy, credentials and fallback route come from that same version. A request that captured the previous version may finish under it even if publication happens a moment later. Future requests capture the new version. Long-running audio sessions release their admission snapshot after admission; they retain their media generation and resolved client identity.

Malformed TOML, unknown fields, invalid policy, missing/invalid credential files, invalid/corrupt MMDB, fallback errors, invalid relay parameters or changes requiring restart reject the **whole reload**. No valid subset is applied. The previous snapshot, database reader, authentication, fallback routes, relay ownership and running media remain in service. A rejected file is not remembered as the new baseline. Fix it and send SIGHUP again.

Reloads serialize. Signal bursts coalesce through Tokio's signal delivery, with one preparation at a time rather than one spawned worker per signal. File reading and validation run on a blocking worker. A reload-only serialization permit bounds preparation; request readers take no configuration mutex, and the atomic publication performs no file/network I/O. Existing limits remain: 128 KiB TOML, at most 64 mounts, 16 relays, 64 trusted-proxy entries, bounded secret reads, 128 MiB MMDB, bounded MMDB verification and existing ACL list ceilings. Each in-flight admission may briefly retain its old immutable snapshot; completed admissions release it. Shutdown cancels serving normally and prevents a prepared candidate from being published after shutdown begins. Reload does not clear drain state.

### Field classification

“Reload” means the field can change in a successful SIGHUP transaction. “Restart” means any change rejects that entire transaction. The classification below covers the current accepted schema. Omitted values are compared after normal defaults and path resolution; mounts and relays are matched by path rather than array position.

| Field | Reload | Restart | Reason |
|---|---|---|---|
| `listen` | No | Yes | Bound public socket is retained. |
| `admin_listen` | No | Yes | Bound administrative socket is retained. |
| `log_filter` | No | Yes | Installed tracing subscriber/filter is fixed; the startup environment override still applies. |
| `trusted_proxies` | Yes | No | New requests use the atomically prepared manual/provider matcher, including `proxy_protocol`; failed reloads retain both previous lists. |
| `[tls]` certificate and key files | Yes | No | Reloaded and validated together; failures keep the active certificate. |
| `[tls]` presence | No | Yes | Enabling or disabling TLS changes the listener protocol. |
| `[access]` presence | Yes | No | Global listener policy belongs to the admission snapshot. |
| `access.ip_allow`, `access.ip_deny`, `access.ip_allow_file`, `access.ip_deny_file` | Yes | No | Compile complete bounded numeric network lists before publication; list files are re-read. |
| `access.user_agent_allow`, `access.user_agent_deny` | Yes | No | Compile supported bounded UA rules before publication. |
| `access.countries_allow`, `access.countries_deny` | Yes | No | Validate country lists together with the candidate MMDB. |
| `access.geoip_database` | Yes | No | Open and verify a fresh reader, including when the path is unchanged. |
| `[[mounts]]` membership, `mounts.path` | No | Yes | Mount allocation and retained-audio reservations are static; add/remove/rename requires restart. |
| `mounts.fallback` | Yes | No | Rebuild the entire bounded routing graph over existing mount objects. |
| `sources.allow_dynamic_mounts` | Yes | No | New dynamic admissions use the switch; connected generations survive disablement. |
| `sources.username`, `sources.secret`, `sources.secret_file` | Yes | No | New dynamic/inherited admissions and metadata updates use the committed credential. |
| `sources.defaults` | Yes | No | Future dynamic generations use the committed descriptive defaults. |
| `mounts.username`, `mounts.secret`, `mounts.secret_file` | Yes | No | New source and legacy metadata authentications use freshly prepared credentials. |
| `mounts.listener_limit` | No | Yes | Local listener permits and active reservations cannot be replaced safely. |
| `[mounts.access]` presence, all six policy lists and the IP list files | Yes | No | Requested-mount listener checks use the new snapshot. |
| `[mounts.source_access]` presence, `ip_allow`, `ip_deny`, `ip_allow_file`, `ip_deny_file` | Yes | No | New raw and framed source admissions use the new source policy. |
| `limits.ring_bytes` | No | Yes | Existing generation rings and byte reservations retain their capacity. |
| `limits.ring_entries` | No | Yes | Existing fixed ring slots and reservations retain their capacity. |
| `limits.join_bytes` | No | Yes | Existing generation join windows retain their configured size. |
| `limits.flac_initialization_bytes` | No | Yes | Existing parsers and initialization reservations retain their ceilings. |
| `limits.flac_frame_bytes` | No | Yes | Existing FLAC parser buffers and reservations retain their ceilings. |
| `limits.max_connections` | No | Yes | Connection admission semaphore is fixed. |
| `limits.max_handshakes` | No | Yes | Handshake admission semaphore is fixed. |
| `limits.max_listeners` | No | Yes | Global listener semaphore and reservations are fixed. |
| `limits.listeners_per_mount` | No | Yes | Inherited local listener semaphores are fixed. |
| `limits.retained_audio_budget` | No | Yes | Validated retained-media reservations cannot be changed under live generations. |
| `limits.relay_allocation_budget` | No | Yes | Keep the validated worker reservation ceiling fixed during reconciliation. |
| `limits.header_timeout_ms` | No | Yes | Existing HTTP parsers/connection tasks retain their deadlines. |
| `limits.source_timeout_ms` | No | Yes | Existing source tasks retain their inactivity deadline. |
| `limits.write_timeout_ms` | No | Yes | Existing writers/monitors retain their stall deadline. |
| `limits.shutdown_timeout_ms` | No | Yes | Server shutdown supervision retains its phase deadline. |
| `[[relays]]` membership, `relays.mount` | Yes | No | Reconcile by mount identity within the unchanged mount set. Reassignment removes the old producer and adds another. |
| `relays.url`, `relays.urls`, `relays.upstreams` and entry `url` | Yes | No | Normalize one ordered list; validate every entry. Any effective list change retires/joins the worker before a primary-first replacement. |
| `relays.username`, `relays.secret_file`, entry `username` and `secret_file` | Yes | No | Reread authentication; changed contents restart that relay even at the same file path. |
| `relays.enabled` | Yes | No | A changed configured value sets replacement desired-running state. |
| `relays.connect_timeout_ms`, `relays.header_timeout_ms`, `relays.audio_timeout_ms` | Yes | No | Changed relay workers use the new bounded deadlines. |
| `relays.initial_backoff_ms`, `relays.max_backoff_ms`, `relays.stable_connection_ms`, `relays.jitter_percent` | Yes | No | Changed relay workers use the new retry parameters. |
| `[hls]` presence | No | Yes | HLS registry, budgets and upload permits are allocated at startup. |
| `hls.username`, `hls.secret`, `hls.secret_file` | Yes | No | New producer requests use the new credential; stored assets stay intact. |
| `hls.cors_origin` | Yes | No | New HLS responses/preflights use the new validated origin. |
| `hls.max_streams` | No | Yes | Registry allocation and stream reservations are fixed. |
| `hls.renditions_per_stream` | No | Yes | Existing stream/rendition capacity contracts remain fixed. |
| `hls.max_renditions` | No | Yes | Global rendition accounting remains fixed. |
| `hls.max_segment_bytes` | No | Yes | Existing segment/upload memory ceilings remain fixed. |
| `hls.max_segments` | No | Yes | Existing rendition object capacity remains fixed. |
| `hls.max_uploads` | No | Yes | Upload semaphore remains fixed. |
| `hls.rendition_budget` | No | Yes | Existing rendition budget objects/reservations remain fixed. |
| `hls.allocation_budget` | No | Yes | Existing global HLS accounting remains fixed. |
| `[management]` presence, `management.token`, `management.token_file` | Yes | No | Enable/disable/rotate authentication for new API requests without rebinding the admin socket. |

There are no configurable worker-thread counts, separate HLS listener bindings or station-metadata defaults in this schema. This checkout also has **no HLS producer IP ACL fields**: `mounts.source_access` governs continuous ingest only, and global listener access governs public HLS GET/HEAD only. Unknown HLS producer-ACL keys reject parsing. Do not configure them on the assumption that another milestone already added them.

### Active sessions and credential rotation

Listener IP, UA and country rule changes affect **new admissions**. Existing listeners remain on their admitted serving mount/generation. Source IP changes affect **new source admissions**; a connected encoder continues normally. Client IPs already recorded for those connections are not recomputed when trusted proxies change. No policy reload scans existing sessions to disconnect them.

Source credential-file contents are reread even when `secret_file` is unchanged. A current authenticated source stays connected. After it disconnects, reconnects require the new credential. `/api/metadata` requests also authenticate with the newly committed mount credential. HLS producer credentials apply to new producer HTTP requests; an already admitted upload can finish. Stored streams, renditions, segments and playlist revisions remain in memory. Candidate HLS and continuous source secrets must still differ.

Management token rotation replaces the accepted token for future API requests. There is no overlap period or permanent second token. Requests admitted with an older snapshot may complete. Disabling `[management]` leaves the API unauthenticated by nobody: requests receive 401. Health and metrics retain their existing unauthenticated administrative behavior.

Prepare the replacement secret/token files and update affected clients for the intended transition, then send SIGHUP. Keep a recovery copy securely if operational recovery needs it. Secret values, Authorization headers and TOML excerpts are not included in reload logs or inspection.

### GeoIP and fallback changes

For an explicit database, replace the MMDB safely on disk, then send SIGHUP. Removing `geoip_database` switches back to the bundled snapshot. Refreshing that embedded snapshot requires rebuilding Quikcast. Quikcast opens and verifies the file afresh even when `geoip_database` is textually unchanged. Changing country rules and replacing the database form one transaction. If verification fails, both the old reader and old policies stay active. There is no automatic download, refresh interval or watcher.

A changed `fallback` takes effect for new GET/HEAD admissions. An existing listener served by `/backup-a` remains there when `/main` starts falling back to `/backup-b`. Reload never migrates a listener cursor or source. The whole graph must still have configured canonical targets, no self-edge/cycle and at most eight mounts including the requested primary. A missing target or cycle rejects every candidate change.

### Relay reconciliation

Relay identity is its configured mount path. Reordering the array does not restart unchanged relays. Unchanged effective configuration **and reread credential bytes for every candidate** preserve the same supervisor, active candidate/connection, retry state and operator desired-running state. Equivalent legacy `url` and one-entry `urls` declarations normalize to the same effective list. Ordering within an upstream list is significant. Changing order, adding/removing an entry or changing effective credentials retires/joins that relay worker and starts a replacement at index 0. **Appending an unused backup also restarts a healthy backup connection**: preserving that connection across list edits is not implemented. Unchanged relays on other mounts continue. All candidate endpoints/secret files are prepared before atomic publication; one invalid backup rejects the whole reload and leaves current workers intact.

Changing URL, credentials, timing, retry fields or `enabled` installs a replacement relay identity. Workers reconcile after the atomic admission snapshot commits: all obsolete workers are cancelled and joined before replacements start. The old source generation closes through its normal lifecycle, so listeners on that generation close normally. New admissions then use the committed fallback graph and current source availability. Relay readiness is asynchronous and is not part of configuration-commit success.

Removing a relay stops its supervisor and producer, but leaves its static mount configured. Adding a relay can target only an already configured mount. The new worker cannot steal an active encoder's generation: normal ownership checks apply, and the relay retries. Internal relay claims continue to bypass external source IP ACLs. Removed relay identities reject stale management commands rather than restarting themselves.

When `enabled` is unchanged, a changed relay inherits the desired-running state sampled during preparation, including an administrative stop. A changed `enabled` value deliberately applies that new value. Administrative requests admitted on the previous snapshot may still complete against that previous identity; avoid racing an operator command with configuration deployment when a specific ordering matters. Unchanged relays preserve live controls directly. Reload preserves server drain; it does not resume drained producers.

### Observability and operator checks

Startup publishes generation **1**. Every successful reload, including a valid no-op, increments it once. Failure keeps it unchanged. The authenticated `GET /api/server` response exposes `config_generation` and `config_committed_at` (Unix milliseconds), and advertises `atomic-config-reload`. Policy inspection on `/api/server` and `/api/mounts` reflects the snapshot used by that API request.

Administrative `/metrics` exposes fixed names without path, IP, rule or secret labels:

- `config_reload_attempts_total`
- `config_reload_successes_total`
- `config_reload_failures_total`
- `config_generation`


The info log reports `configuration reload committed` with its generation. Rejection logs report `configuration reload rejected; previous configuration remains active` with the configuration path, failing field/object and concrete reason, including underlying parser or OS errors. TOML diagnostics include line/column and field paths where available, without source excerpts that might contain credentials. Existing readiness stays based on drain/shutdown rather than the validity of the latest file on disk. Successful reload does not reset counters or in-memory HLS assets.

For a local rehearsal, start an isolated instance, attach a source/listener, note the generation, edit a listener deny rule and send SIGHUP. The old listener continues; a new localhost listener receives 403 if the deny includes `127.0.0.1`. Restore the policy and reload again. To test rollback, introduce malformed TOML or change a restart-required port: the failure counter increases, generation stays unchanged, and requests still use the previous policy. Correct the candidate before retrying. Blocking a public address does not block direct localhost connections: use the resolved `client_ip` shown by listener inspection.

A systemd unit can opt into `systemctl reload quikcast` with:

```ini
[Service]
ExecReload=/bin/kill -HUP $MAINPID
```

Use a service whose main PID is the daemon. `systemctl reload`/`kill` confirms signal delivery, not completed validation or relay connectivity. Check logs and generation/success/failure metrics to establish the result. There is no synchronous acknowledgement through the signal itself.

## Drain, shutdown, restart and rotation {id="drain-shutdown-restart-and-rotation"}

Drain is an authenticated native API operation, not a TOML switch:

```sh
{ printf 'Authorization: Bearer '; cat secrets/local-example/management-token; } |
  curl --fail --silent --show-error --header @- --request POST \
    http://127.0.0.1:9090/api/server/drain
```

Drain is one-way within a process. Repeating it is idempotent; there is no undrain/resume API. It does not schedule an automatic exit.

- Readiness becomes 503; liveness/inspection stay available.
- New continuous sources/listeners and new HLS producer mutations/uploads reject.
- Admitted continuous source/listener sessions continue under their ordinary EOF/timeout/control rules.
- An already connected relay continues; after it ends, drain suppresses new retry attempts. Manual reconnect rejects.
- Already published HLS objects stay readable, but no new publication can advance the stream; playback eventually reaches retained content's edge.
- A previously admitted HLS upload can finish according to its existing ownership; drain rejects new producer work at admission.

Ctrl+C/SIGINT or SIGTERM initiates real shutdown: close listeners, cancel owned work, close generations and join supervised tasks within the shutdown phase deadline. A normal restart begins accepting again, reloads static credentials/config, and starts relays according to `enabled`.

Restart clears active listener/source sessions, runtime stop intent, counters, opaque identities, cached generations and HLS assets. Encoders and players reconnect; an external HLS producer must register/upload/publish again. The test HLS adapter generates a new stream name per invocation, so it prints a new playback URL rather than silently restoring the old one.

SIGHUP applies supported changes and secret rotation atomically; see [atomic configuration reload](#atomic-configuration-reload) for the complete classification and active-session semantics. Restart is still needed for bindings, mount membership and capacity/budget fields. Runtime operator controls are not persisted across restart. Keep recovery credentials securely when a coordinated transition requires them; do not publish actual values in reports.

## Startup rejection and troubleshooting {id="startup-rejection-and-troubleshooting"}

Configuration can parse correctly and still fail semantic validation, credential loading, logging initialization or OS binding. The CLI exits unsuccessfully rather than serving with an invalid partial setup. There is no automatic fallback to a different config.

### Reading configuration diagnostics

Startup failures identify the configuration file and distinguish read, TOML syntax/schema, and validation/preparation failures. For example:

```text
failed to deserialize configuration /etc/quikcast/quikcast.toml (schema):
TOML syntax/schema error at line 3, column 17: invalid type: string, expected usize
in `limits.max_listeners`
```

Semantic and external-file failures identify the field or array index:

```text
sources: secret_file: failed to read /run/secrets/quikcast-source:
No such file or directory (os error 2)

mounts[1].fallback: unknown fallback mount "/backup"
```

Correct the indicated field, file path or permissions and retry startup or SIGHUP. A rejected reload reports the detailed reason and explicitly states that the previous configuration remains active. It applies no part of the rejected candidate. Secret contents, Authorization values and TOML source excerpts are omitted.

### Relay has no matching mount

Every relay needs an exact matching `[[mounts]]` path. A relay `mount = "/f5"` with only `path = "/radio.mp3"` rejects. Fix the local path pairing; the upstream URL need not share the same path.

The repository's editable `config/quikcast.example.toml` may contain local development edits. Do not assume that file is a complete validated deployment config. The complete example in this guide is independently checked; create its referenced credentials before using it.

### Credential cannot be loaded or does not authenticate

Check the path relative to the actual config directory, file readability, exactly-one-field rule, password/token length and extra newline/quote/BOM bytes. Use the correct scope: source Basic, upstream Basic, HLS Basic and management Bearer are different. A relay mount rejects encoder ownership even with its correct local source password.

### Budget or capacity rejected at startup

Check global listener/connection relationships, `join_bytes <= ring_bytes`, ring entries, FLAC bounds and deadline ranges. Recalculate conservative reservations after adding mounts/listeners or changing buffers. HLS budget and window admission rules are separate from continuous audio reservations. Overflow rejects rather than wrapping.

### Port cannot bind

Stop the existing process or choose distinct unused bindings. Hostnames/URLs are not socket-address settings; IPv6 literals need brackets. Admin must be loopback. Non-loopback public binding does not enable TLS or configure a firewall.

### Stream path returns 404

Confirm exact case-sensitive configured path, active source/relay state and codec initialization readiness. A configured but source-less continuous mount is not an empty playable stream. HLS requires registration **and publication**; after restart its old assets are absent until repopulated.

### Listener receives 403 Forbidden

Check both `[access]` and the requested mount's `[mounts.access]`: a mount allow cannot bypass global restrictions. Verify the resolved client IP/trusted proxy chain, case-sensitive UA mode/value and any nonempty country allow requirement. A localhost/private client fails country allow even when IP allow matches. The public error deliberately hides the reason; inspect sanitized management policy fields, the three access-denial counters and opt-in debug reason logs. HEAD follows the same ACL decision. During drain, continuous GET returns 503 before access evaluation.

### Source encoder receives 403 Forbidden

Check only the claimed mount's `[mounts.source_access]` IP rules and its canonical client IP/trusted proxy configuration. Deny wins; nonempty allow requires a match. Credentials cannot bypass a denied address, and changing listener `[access]` does not fix an encoder ACL. A blocked Expect upload should receive its final 403 before 100 Continue. Inspect mount source-rule counts, `source_access_denied_ip_total` and opt-in debug reasons. During drain, source ingest returns 503 first.

### Access policy or GeoIP rejects startup

Check the policy field named in the startup error, mount-local `source_access` IP rules and bounds, IP/CIDR syntax, optional list-file paths with their reported line numbers, UA mode and 1–256-byte value, ISO alpha-2 codes or `XK` (Kosovo) and per-list bounds. Mount country restrictions use the bundled database unless the global database path overrides it; a mount cannot declare its own. Resolve relative database and list-file paths beside the TOML file and verify readability, list-file syntax, MMDB integrity/country schema and fixed database validation limits. A configured unusable database rejects startup even with no active country restrictions. Quikcast does not silently disable the policy or download a replacement.

### Listener is refused or disconnects

Check drain, connection/global/per-mount limits, missing source/readiness, slow-consumer ring eviction, socket write stalls and source EOF. A smaller ring can shorten available catch-up history; increasing it is not a substitute for resolving a required-client correctness issue. Native inspection/disconnect reasons help distinguish the paths.

### Relay keeps retrying

Inspect `/api/relays/MOUNT` for state, sanitized error, upstream status and next retry. Check endpoint/credentials, format, certificate and timeout contract. Stop it administratively to suppress retry. Restart re-applies static `enabled`; editing `enabled` alone does nothing; send SIGHUP to reconcile it.

### Browser HLS fails while FFmpeg works

Check player support, exact CORS origin, public TLS certificate/route and actual Range requests. Range is rejected by the current contract. Also confirm playlist advancement, producer authentication/admission and declared media data. A finalized FFmpeg fixture alone does not establish live browser compatibility.

### Logs or startup fail with stdout redirection

Use a terminal or actively draining collector, not a regular-file daemon stdout. Do not rely on loss-free logging under a stopped collector. Inspect the dropped-record metric and collector lifecycle independently.

## Fixed limits and settings that do not exist {id="fixed-limits-and-settings-that-do-not-exist"}

The schema contains every operator-settable key documented above. Some bounds are fixed implementation contracts rather than configuration knobs:

- Inbound initial request parser: **16 KiB**, **64 header fields**.
- Continuous transport chunk size: **16 KiB**.
- Station metadata aggregate: **8 KiB**; unsupported fields are not mirrored arbitrarily.
- Local MP3/AAC ICY interval: **16,000 audio bytes**, track title at most **1,024 bytes**.
- Shared Ogg page bound: **65,307 bytes**, initialization: **65,536 bytes**. Ogg FLAC has its own fixed mapping count/packet limits; native FLAC keys do not alter them.
- Source IP allow and deny lists: **10,000 entries each per mount**, counting distinct inline and file rules; optional list files; no global source ACL.
- Listener IP allow/deny lists: **10,000 entries each**, counting distinct inline and file rules, independently per global/mount policy; UA lists: **256 entries each**; country lists: **249 entries each**.
- UA rule values: **1–256 bytes**, case-sensitive exact/prefix/substring only.
- Shared country MMDB: **128 MiB**, at most **2 million network records** during country-schema validation; loaded once before binding.
- Two retained continuous generations per configured mount.
- Relay outbound headers: **16 KiB / 64 fields**; ICY remote block at most **4,080 bytes**, remote metadata interval **1–16,777,216**.
- Relay DNS/driver/address-count bounds, hostname/certificate validation and response framing rules: [relay contract](continuous-relays.md).
- HLS description/upload/retention rules: [HLS publishing guide](hls-audio-containers.md).

No configuration keys currently implement encoder subprocesses, AutoDJ, continuous-to-HLS conversion, persistent databases (listener history is volatile, see the [management API](management-api.md#listener-history)), arbitrary new codecs, source takeover/priorities, global source ACLs, source UA/GeoIP restrictions, metadata/management ACLs, per-rendition HLS ACL tables, regex UA rules, ASN/city filtering, automatic GeoIP updates, custom relay CA/client certificates, LL-HLS/encryption/disk persistence, or a web administration UI.

Source station/track metadata, HLS rendition descriptions, runtime stop/drain commands, TLS proxy configuration and OS/service-manager limits live in their respective producer/control/deployment interfaces. Do not put invented equivalents into TOML: unknown fields reject startup.

Check your encoder, players and proxy configuration before making a stream available to listeners.

## Signed listener URL authentication

See [signed expiring listener URLs](signed-listener-urls.md) for mount-local and HLS stream configuration, exact signing rules, external PHP signing, atomic key rotation, sanitized management fields, and protected cache/Range semantics.
