# Quikcast configuration guide

> Looking for every setting with its default, accepted values and reload behaviour? See the [configuration reference](configuration-reference.md).

This guide covers server setup, streams, credentials, access restrictions, relays, HLS and configuration reloads.

Quikcast reads one UTF-8 TOML file at startup and rereads the same canonical file on SIGHUP for supported runtime changes. It serves externally encoded continuous audio, pulls configured continuous relays, and independently serves externally produced MPEG-TS, packed AAC/MP3 and fMP4 AAC/FLAC HLS assets. The daemon does not run FFmpeg, encode, decode, transcode, remux, generate HLS from a continuous mount, or run an AutoDJ.

## Contents

1. [Start the server and choose a configuration](#start-the-server-and-choose-a-configuration)
2. [Complete local example: BUTT, relay, management and HLS](#complete-local-example-butt-relay-management-and-hls)
3. [TOML rules, paths and defaults](#toml-rules-paths-and-defaults)
4. [Top-level settings](#top-level-settings)
5. [Credentials and secret files](#credentials-and-secret-files)
6. [Continuous mounts](config-mounts.md#continuous-mounts), including [dynamic sources](config-mounts.md#dynamic-continuous-source-mounts)
7. [Fallback mounts: configuration and behavior](config-mounts.md#fallback-mount-configuration)
8. [Listener access control](config-access.md#listener-access-control)
9. [Source ingest IP access control](config-access.md#source-ingest-ip-access-control)
10. [Continuous resource limits](config-mounts.md#continuous-resource-limits)
11. [Native FLAC limits](config-mounts.md#native-flac-limits)
12. [Continuous relays](config-relays.md#continuous-relays)
13. [HLS configuration and producer responsibilities](config-hls.md#hls-configuration-and-producer-responsibilities)
14. [Management, health and metrics](config-operations.md#management-health-and-metrics)
15. [TLS, reverse proxies and forwarded addresses](config-operations.md#tls-reverse-proxies-and-forwarded-addresses)
16. [Atomic configuration reload](config-operations.md#atomic-configuration-reload)
17. [Drain, shutdown, restart and rotation](config-operations.md#drain-shutdown-restart-and-rotation)
18. [Startup rejection and troubleshooting](config-operations.md#startup-rejection-and-troubleshooting)
19. [Fixed limits and settings that do not exist](config-operations.md#fixed-limits-and-settings-that-do-not-exist)

## Start the server and choose a configuration {id="start-the-server-and-choose-a-configuration"}

From the repository root:

```sh
cargo run --locked -- --config secrets/dev/quikcast.toml
```

Or run an already built binary:

```sh
./target/debug/quikcast --config secrets/dev/quikcast.toml
```

The executable also supports configuration selection through the environment:

```sh
QUIKCAST_CONFIG=secrets/dev/quikcast.toml ./target/debug/quikcast
```

An explicit `--config PATH` takes precedence over `QUIKCAST_CONFIG`. There is no implicit search for `quikcast.toml`: supply the flag or environment variable. The configuration filename is arbitrary.

The daemon accepts `--config PATH` and `--check` (alias: the `check-config` word). Extra arguments reject startup. `--check` runs the full startup validation: it parses the file, reads every secret, IP list, TLS certificate and country database, and prepares all policies, then prints `configuration ok` and exits `0` without binding any socket. On failure it prints the same diagnostic as startup and exits `1`. Run it in CI or before sending SIGHUP. There is no `--mount`, `--port`, reload command, or built-in operator CLI.

```sh
./target/debug/quikcast --config secrets/dev/quikcast.toml --check
```

To override only logging:

```sh
QUIKCAST_LOG=quikcast=debug ./target/debug/quikcast --config secrets/dev/quikcast.toml
```

`QUIKCAST_LOG` overrides `log_filter` when it is valid Unicode. No other TOML field has an environment override. `RUST_LOG` is not read by this executable. Invalid log-filter syntax rejects startup.

Configuration and credentials are loaded before serving. Editing a file alone does not apply a change. Send SIGHUP for supported changes; restart-required settings reject reload. See [atomic configuration reload](config-operations.md#atomic-configuration-reload). Stop an existing instance before starting another on the same ports.

## Complete local example: BUTT, relay, management and HLS {id="complete-local-example-butt-relay-management-and-hls"}

This example follows the tested arrangement: BUTT publishes to `/beef`, while `/radio.mp3` is reserved for an upstream relay. HLS has its own producer API and is not a third continuous mount.

Save the following as `secrets/local-example/quikcast.toml`. The numbers are illustrative functional limits, not a tested production capacity rating.

```toml
# Root settings must appear before the named tables below.
listen = "127.0.0.1:8000"
admin_listen = "127.0.0.1:9090"
log_filter = "quikcast=info"
[trusted_proxies]
ips = []
providers = []

[limits]
ring_bytes = 4194304
ring_entries = 4096
join_bytes = 65536
flac_initialization_bytes = 65536
flac_frame_bytes = 1048576
max_connections = 256
max_handshakes = 32
max_listeners = 128
listeners_per_mount = 64
retained_audio_budget = 67108864
relay_allocation_budget = 2097152
header_timeout_ms = 5000
source_timeout_ms = 10000
write_timeout_ms = 10000
shutdown_timeout_ms = 10000

[management]
token_file = "management-token"

[hls]
username = "hls"
secret_file = "hls-ingest"
max_streams = 16
renditions_per_stream = 8
max_renditions = 64
max_segment_bytes = 2097152
max_segments = 1024
max_uploads = 4
rendition_budget = 134217728
allocation_budget = 536870912
# Uncomment for an actual browser player on this exact origin:
# cors_origin = "https://player.example.com"

[[mounts]]
path = "/beef"
username = "source"
secret_file = "beef-source"
listener_limit = 32

[[mounts]]
path = "/radio.mp3"
username = "source"
secret_file = "radio-local"
listener_limit = 32

[[relays]]
mount = "/radio.mp3"
url = "http://upstream.example:8000/lofi"
enabled = true
connect_timeout_ms = 10000
header_timeout_ms = 5000
audio_timeout_ms = 10000
initial_backoff_ms = 1000
max_backoff_ms = 60000
stable_connection_ms = 30000
jitter_percent = 20
```

Generate the four separate credentials once, before first startup:

```sh
mkdir -p secrets/local-example
chmod 700 secrets/local-example
umask 077
openssl rand -hex 32 > secrets/local-example/beef-source
openssl rand -hex 32 > secrets/local-example/radio-local
openssl rand -hex 32 > secrets/local-example/hls-ingest
openssl rand -hex 32 > secrets/local-example/management-token
```

These commands overwrite existing files if repeated. Generate a new directory for a new example; do not accidentally rotate a running setup's credentials. Generated files contain 64 hexadecimal characters and a trailing LF, which the loader strips. Keep real secrets out of version control, screenshots and shared reports.

Run:

```sh
./target/debug/quikcast --config secrets/local-example/quikcast.toml
```

For BUTT, use Icecast, address `127.0.0.1`, port `8000`, mount `/beef`, username `source`, and the contents of `beef-source` as the password. Select an audio format the encoder and Quikcast both support. For the existing MP3 validation, select MP3.

Listener URLs are `http://127.0.0.1:8000/beef` and `http://127.0.0.1:8000/radio.mp3`. Each works only while its source generation has playable media. Relay startup is asynchronous: global readiness does not mean every upstream has connected.

HLS playback URLs appear only after an external producer registers streams/renditions, uploads segments and publishes their descriptions. The URL shape is `http://127.0.0.1:8000/hls/STREAM/master.m3u8`; do not create a `[[mounts]]` entry for it.

## TOML rules, paths and defaults {id="toml-rules-paths-and-defaults"}

- `[[mounts]]` and `[[relays]]` are arrays of tables. Repeat the header for every mount/relay.
- `[limits]`, `[sources]`, `[management]`, `[hls]` and `[access]` are single tables. `[mounts.access]` and `[mounts.source_access]` belong to their preceding `[[mounts]]` entry. Do not repeat them as arrays.
- Root keys must be outside those tables. Placing `listen` after `[limits]` makes it a limits key and startup rejects it.
- Integers are plain byte counts, counts or milliseconds as documented. Strings such as `"4MiB"` and `"10s"` are not accepted. TOML integer separators such as `4_194_304` are valid; `1 MiB = 1,048,576 bytes`.
- Unknown fields are rejected at every configuration level. Misspellings do not silently fall back to defaults. Duplicate TOML keys are errors.
- The file is limited to **131,072 bytes (128 KiB)** and must be UTF-8.
- Relative `secret_file`, `token_file` and `geoip_database` paths resolve beside the **configuration file**, not beside the executable and not relative to the shell's working directory. Absolute paths remain absolute. `~`, `$HOME`, and `${VARIABLE}` are not expanded inside TOML strings.
- Omitted root/limits fields use their defaults. Omitted `mounts`/`relays` become empty lists; omitted `[trusted_proxies]` trusts no proxies. At least one configured continuous mount, `[hls]` section, or usable global `[sources]` credential is necessary.
- Omitting `[hls]` disables HLS. Including it requires valid HLS credentials, even if no stream has yet been published.
- Omitting `[access]` and mount access tables leaves playback unrestricted by listener ACLs. Mount/global country rules use the embedded IPv4/IPv6 database unless `[access].geoip_database` overrides it.
- Omitting `[management]` leaves native `/api` access fail-closed. Health/metrics on the private binding and the independently authenticated HLS producer API have their own behavior; the admin listener is still created.

## Top-level settings {id="top-level-settings"}

### `listen`

Default: **`"127.0.0.1:8000"`**. Numeric IP address and port for public continuous source/listener traffic and HLS delivery. It is a socket address, not a hostname or URL.

Examples: `"127.0.0.1:8000"` for local/proxy-only access, `"0.0.0.0:8000"` for all IPv4 interfaces, and `"[::1]:8000"` for IPv6 loopback. Do not assume an IPv6 wildcard also accepts IPv4 identically on every OS. These listeners speak plain HTTP unless you add a [`[tls]`](configuration-reference.md#tls) table, which secures the public listener only.

Port `0` asks the OS to choose an ephemeral port. Startup logs show the actual binding. There is no enforced fixed lower port; OS privileges and conflicts still determine whether binding succeeds.

### `admin_listen`

Default: **`"127.0.0.1:9090"`**. Numeric loopback socket address for native management, private health/metrics and HLS producer operations. `"[::1]:9090"` is valid. A non-loopback address such as `"0.0.0.0:9090"` is rejected.

Public and admin addresses cannot be exactly identical when their port is nonzero. Overlapping wildcard/specific bindings can still collide at the OS even when their text differs. Keep the admin binding behind a trusted private access path; a public reverse proxy must not forward arbitrary requests into it.

### `log_filter`

Default: **`"quikcast=info"`**. A tracing `EnvFilter` expression. Examples: `"quikcast=debug"` or `"quikcast=info,hyper=warn"`. `QUIKCAST_LOG` overrides it. The implementation does not offer file rotation or an in-process log database.

On Unix, stdout must be a terminal, pipe, socket or character device. Directly redirecting daemon stdout to a regular file is rejected because storage writes could block serving:

```sh
# Foreground terminal: supported.
./target/debug/quikcast --config secrets/local-example/quikcast.toml

# Draining collector: supported; manage both processes in a real service setup.
./target/debug/quikcast --config secrets/local-example/quikcast.toml | tee quikcast.log

# Direct regular-file stdout: rejected by the logger.
# ./target/debug/quikcast --config CONFIG > quikcast.log
```

The CLI logger currently requires Unix. Records are bounded to 4,096 bytes and writes are nonblocking; truncated/failed/partial writes count as dropped records. Keep the collector draining. Logging is operational diagnostics, not a durable audit guarantee. When using a pipeline, manage the daemon PID/signals and collector separately rather than assuming the last pipeline process is Quikcast.

### `trusted_proxies`

Default: no trusted proxies. Both fields are optional and default to empty lists. `ips` accepts individual IPv4 and IPv6 addresses and IPv4 and IPv6 CIDR networks, with at most **64** manual entries. IPv4 prefixes are `0–32`; IPv6 prefixes are `0–128`. Bare addresses normalize to `/32` or `/128`; IPv4-mapped IPv6 addresses normalize to IPv4 consistently with client identity. Hostnames and ports are rejected. Invalid entries identify `trusted_proxies.ips[index]`.

```toml
[trusted_proxies]
ips = ["127.0.0.1", "10.0.0.0/8", "2001:db8::1", "2001:db8::/32"]
providers = ["cloudflare"]
```

Only `ips`, `providers` and `proxy_protocol` are accepted in this table. Unknown providers fail with an indexed diagnostic. Repeated providers and equivalent manual networks are deduplicated during preparation; manual/provider overlap is allowed and retains provider identity.

`proxy_protocol = true` makes the public listener expect a [PROXY protocol](https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt) v1 or v2 header at the start of every connection, before TLS and HTTP. Use it behind a layer-4 load balancer (HAProxy, nginx `stream`, AWS NLB) that cannot add `X-Forwarded-For`. It requires `ips` or `providers`: only peers matching them may send the header, and connections from any other peer are closed without a response. The client address in the header replaces the socket peer for access rules, GeoIP, statistics and logs. `LOCAL` and `UNKNOWN` headers (health checks) keep the socket peer. A missing or malformed header closes the connection. The admin listener never uses PROXY protocol. Changing `proxy_protocol` applies on SIGHUP to new connections.

```toml
[trusted_proxies]
ips = ["10.0.0.0/8"]
proxy_protocol = true
```

Cloudflare's official [IPv4 ranges](https://www.cloudflare.com/ips-v4) and [IPv6 ranges](https://www.cloudflare.com/ips-v6) are bundled with Quikcast (15 IPv4 and 7 IPv6 ranges, verified 2026-10-10). There is no HTTP fetch at build, startup, runtime, or reload. Future releases can manually update the bundled ranges.

For a direct peer independently matched to the enabled Cloudflare provider, one valid plain IP in `CF-Connecting-IP` takes precedence, followed by the existing trusted `X-Forwarded-For` logic, then the socket peer. Duplicate, malformed, comma-separated, hostname or port-bearing Cloudflare values are ignored safely. Spoofed Cloudflare headers from untrusted clients are ignored. A manual entry alone never grants Cloudflare header authority, even if its address belongs to Cloudflare.

For Cloudflare → HAProxy → Quikcast, trust HAProxy via `ips` and configure it to forward a correct `X-Forwarded-For` chain. The enabled provider can match Cloudflare hops during the existing chain walk, but `CF-Connecting-IP` forwarded through HAProxy is not authoritative: only a direct Cloudflare transport peer qualifies. Only trust actual controlled peers; this changes the shared client identity used by ACLs, GeoIP, inspection, statistics and logs. It does not grant credentials or bypass limits.

### `tls`

Default: disabled; the public listener speaks plain HTTP and an external proxy terminates TLS. Add a `[tls]` table to serve HTTPS directly on `listen`:

```toml
[tls]
cert_file = "secrets/tls/fullchain.pem" # PEM chain, leaf first, at most 8 certificates
key_file = "secrets/tls/privkey.pem"    # PEM private key (PKCS#8, PKCS#1 or SEC1)
```

Paths resolve relative to the configuration file. Files are read when the configuration is prepared, so a missing, oversized (certificate chain 256 KiB, key 64 KiB), malformed or mismatched pair fails startup or a SIGHUP reload while the previous certificate stays active. A successful SIGHUP swaps the certificate for new connections without dropping existing listeners, so certificate renewals need no restart. Enabling or disabling `[tls]` requires a restart. Only the public listener uses TLS; `admin_listen` stays plain and loopback. TLS 1.2 and 1.3 are offered with ALPN `http/1.1`. Plaintext requests to a TLS listener are closed without a response. The TLS handshake shares the `header_timeout_ms` deadline and the `max_handshakes` budget. Encoders and ICY clients must connect with `https://` (or TLS) to a TLS listener. Set `ui.secure_cookie = true` when the console is served over HTTPS.

## Credentials and secret files {id="credentials-and-secret-files"}

There are four separate credential uses:

1. **Mount credentials:** Basic authentication for that mount's encoder and source metadata updates.
2. **Upstream relay credentials:** optional Basic credentials sent to the remote origin; unrelated to the mount's local credential.
3. **HLS producer credentials:** Basic authentication for the typed private HLS ingest/publication API.
4. **Management token:** Bearer authentication for native `/api` inspection/control.

For mount and HLS credentials, configure **exactly one** of `secret` or `secret_file`. For management, configure **exactly one** of `token` or `token_file`. Providing both or neither in an enabled scope rejects startup. Optional relay authentication uses a different rule: supply both `username` and `secret_file`, or omit both.

Local mount/HLS usernames must be **1–64 bytes**, ASCII graphic characters, without whitespace or `:`. Default usernames are `source` and `hls`, respectively. Their passwords must be **16–512 bytes** after stripping a final newline. The implementation enforces byte length, not an entropy score; generate unpredictable credentials. Unlike relay passwords and management tokens, local Basic password validation does not require all password bytes to be ASCII graphic. Hexadecimal secrets avoid encoding/interoperability problems and are the recommended example format. A password may contain `:`; a username may not.

Management tokens must be **32–512 bytes**, all ASCII graphic characters without whitespace. Relay upstream passwords must be **1–512 bytes**, all ASCII graphic characters without whitespace; they may need to match an origin's short existing password.

Secret loaders strip exactly one trailing LF or CRLF. They do not trim spaces, quotes, a UTF-8 BOM, or extra blank lines. A secret file contains only the secret, not `password=...`, TOML, JSON or a quoted string. Reads are bounded and oversized content rejects. Files are read at startup and on SIGHUP; later edits take effect only after successful reload or restart.

HLS must not reuse **any configured mount's password**, including a relay mount's local password. Startup checks actual password bytes, regardless of username. Mount-to-mount secret reuse is not prohibited by this check, and the management token is not cross-compared with Basic secrets; use distinct values for all scopes anyway so rotation and disclosure stay contained.

Inline alternatives are accepted:

```toml
[[mounts]]
path = "/example"
username = "source"
secret = "REPLACE_WITH_A_GENERATED_SOURCE_SECRET"
```

The illustrative string is not a production secret. Prefer files because shared configs can then omit actual values. File permissions, owner access, storage and backup handling are deployment responsibilities; the daemon does not itself enforce `chmod 600` or encrypt files. Basic and Bearer credentials need an appropriately trusted local/private path or external TLS when transmitted over a network.

