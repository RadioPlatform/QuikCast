# Listener and source access

This page covers listener access control and source ingest IP access control.

## Listener access control {id="listener-access-control"}

Listener access configuration restricts public playback using the resolved client IP, request User-Agent and country from the bundled MMDB or an operator-provided override. It is optional: omitting both `[access]` and `[mounts.access]` keeps existing unrestricted listener behavior. An empty table or empty list adds no restriction. Listener access is separate from source, HLS producer and management credentials.

### Global and mount tables

`[access]` defines the server-wide policy. `[mounts.access]` adds restrictions to the most recently declared `[[mounts]]` entry. Every continuous listener must pass **global policy AND requested-mount policy**. A mount cannot override a global deny, disable the global policy or bypass a global allow requirement.

All six list fields below are available in both tables, plus optional `ip_allow_file` and `ip_deny_file` companions. Their defaults are **`[]`** and **omitted**. `geoip_database` is available only in the global table and defaults to **omitted (use the bundled database)**. There is no `enabled`, `override`, `disable_global`, rule-order or boolean-expression setting.

Place root settings before named tables. Put each `[mounts.access]` immediately after its owning mount's fields; begin the next mount with another `[[mounts]]`. Once `[mounts.access]` is open, `listener_limit`, `fallback` and source credential fields would be interpreted as access keys and rejected. Do not repeat `[access]` to add another field; merge into the existing table.

### `ip_deny`

Default: **`[]`**. At most **10,000** entries per policy, counting inline and file rules together. A matching address or CIDR rejects the request, even if it also matches `ip_allow`. Matching uses typed IP/network values, not string prefixes.

```toml
[access]
ip_deny = [
    "203.0.113.10",         # Exact IPv4 address.
    "198.51.100.0/24",      # IPv4 network.
    "2001:db8::1",          # Exact IPv6 address.
    "2001:db8:dead::/48"     # IPv6 network.
]
```

The example documentation addresses illustrate syntax; replace them with the addresses/networks appropriate to your deployment. Bare addresses behave as `/32` for IPv4 and `/128` for IPv6. Ordinary prefix ranges are **0–32** and **0–128**. Host bits in a CIDR are masked: `192.0.2.9/24` and `192.0.2.0/24` represent the same network. Invalid IPv4, malformed IPv6, invalid prefixes, hostnames and port-bearing values reject startup.

### `ip_allow`

Default: **`[]`**. At most **10,000** entries per policy, counting inline and file rules together, with the same address/CIDR syntax and validation as `ip_deny`. A nonempty list requires the resolved client IP to match at least one entry. An empty list imposes no positive IP requirement.

```toml
[[mounts]]
path = "/lan"
secret_file = "secrets/lan-source"

[mounts.access]
ip_allow = ["10.0.0.0/8", "192.168.0.0/16", "fd00::/8"]
```

If the global policy also has `ip_allow`, the client must match the global list and this mount's list. The two lists are not combined into a larger alternative allow set. IP allow does not bypass country or UA restrictions.

### `ip_allow_file` and `ip_deny_file` {id="ip-list-files"}

Default: **omitted**. Optional path to a newline-delimited rule file for the matching list. Relative paths resolve beside the TOML configuration. File lines use the same exact-address/CIDR syntax and validation as the inline lists. Blank lines and lines beginning with `#` are ignored, and surrounding whitespace is trimmed; there are no inline trailing comments.

```toml
[access]
ip_deny = ["203.0.113.10"]
ip_deny_file = "lists/blocked-networks.txt"
```

```text
# lists/blocked-networks.txt
198.51.100.0/24
2001:db8:dead::/48
```

File rules merge with the inline list into one deduplicated list, and the combined input counts toward the same **10,000-entry** ceiling. Missing, unreadable, non-UTF-8 or oversized files reject configuration before binding. A malformed line rejects with the file path and line number. Files are read during configuration preparation, not watched: SIGHUP re-reads each list file, and a rejected reload preserves the previous policy.

### Resolved IP, trusted proxies and mapped IPv4

IP policy and GeoIP lookup use the same canonical client address produced by the existing `trusted_proxies` resolver. With no trusted peer, this is the socket peer's IP. For a direct verified Cloudflare provider peer it prefers a valid `CF-Connecting-IP`; otherwise a trusted proxy uses the validated address obtained by walking the forwarded chain. A forwarded header from an untrusted socket peer is ignored; access control does not have a second forwarded-IP parser.

IPv4-mapped IPv6 peers and forwarded hops normalize to IPv4. Thus `::ffff:192.0.2.1` matches `192.0.2.0/24`. A mapped rule such as `::ffff:192.0.2.0/120` normalizes to `192.0.2.0/24`; mapped rule prefixes **96–128** become IPv4 prefixes **0–32**. Mapped rules with prefixes below 96 reject startup. Ordinary IPv6 rules apply to IPv6 identities; mapped identities use IPv4 rules after normalization.

Trust only your actual proxy infrastructure and configure it to supply the real client chain correctly. A broad or incorrect trust configuration can change the identity used by IP and country restrictions. See [TLS, reverse proxies and forwarded addresses](config-operations.md#tls-reverse-proxies-and-forwarded-addresses) for header bounds and chain validation.

### `user_agent_deny`

Default: **`[]`**. At most **256** rules per policy. Any matching deny rejects, including a UA that also matches an allow rule. Each rule requires one explicit mode:

- `exact:<value>` compares the entire User-Agent.
- `prefix:<value>` compares its beginning.
- `substring:<value>` searches anywhere in the value.

```toml
[access]
user_agent_deny = [
    "exact:bad-monitor",
    "prefix:curl/",
    "substring:python-requests"
]
```

Matching is **case-sensitive**. `prefix:curl/` matches `curl/8.0` but not `Curl/8.0`. Mode names are also case-sensitive. Values must contain **1–256 bytes** and no control characters. Empty values, missing/unknown modes and oversized values reject startup. Plain strings are not implicit substring rules; regex and wildcard modes are not supported. Rule parsing happens once during startup.

A missing or non-text User-Agent does not match a deny rule, so deny-only UA configuration permits its absence unless another category rejects. Runtime matching uses the complete already-parsed header within the existing **16 KiB** aggregate HTTP header ceiling. It does not use the truncated copy retained for management inspection.

### `user_agent_allow`

Default: **`[]`**. At most **256** rules per policy, using the same exact/prefix/substring syntax, case behavior and value bounds. With a nonempty list, at least one rule must match. Missing or non-text User-Agent fails this requirement. An empty list requires no UA match.

```toml
[[mounts]]
path = "/players"
secret_file = "secrets/players-source"

[mounts.access]
user_agent_allow = ["exact:station-player", "prefix:RadioPlayer/"]
user_agent_deny = ["substring:unsupported-build"]
```

A request with `RadioPlayer/1 unsupported-build` is denied despite matching the prefix allow rule. User-Agent is client-controlled and spoofable; filtering is an access/compatibility feature, not identity authentication.

### `geoip_database`

Default: **omitted (use the bundled database)**. Quikcast embeds the combined IPv4/IPv6 `user-country.mmdb` from [ip-location-db](https://github.com/sapics/ip-location-db), distributed under PDDL. See [provenance and refresh instructions](../../../assets/geoip/README.md). An explicit path overrides this with an operator-installed MMDB containing usable `country.iso_code` or `country_code` records. Configure it only in `[access]`; mount tables do not accept a database path.

```toml
[access]
geoip_database = "/etc/quikcast/GeoLite2-Country.mmdb"
```

A relative path, such as `geoip_database = "geoip/country.mmdb"`, resolves beside the configuration file. With a config at `/etc/quikcast/quikcast.toml`, that example reads `/etc/quikcast/geoip/country.mmdb`. Absolute paths remain absolute. Tilde and environment-variable expansion are not performed.

Global and mount country lists share the selected database; no path is required to use the bundled copy. IP and UA policies do not require country lookups. If a path is configured, Quikcast opens and validates it even if no country restrictions are active. Missing/unreadable files, corrupt MMDB structures, incompatible country data, invalid record country codes, and databases without any usable `country.iso_code` or `country_code` records reject startup before binding.

The file is limited to **134,217,728 bytes (128 MiB)**. Country-schema validation permits at most **2,000,000 network records**. Explicit files are loaded into a reusable immutable reader at startup and reopened on reload. The embedded database is verified once per process and shared across reloads. Admission uses in-memory lookup; it does not reopen files, contact MaxMind, call a GeoIP API or perform DNS queries. Global and mount evaluation share one lazy lookup result when both need it.

The bundled snapshot is refreshed by rebuilding Quikcast with an updated asset. The operator owns acquisition, licensing, installation, readability and updates for explicit database files. Quikcast performs no automatic downloads, refreshes or file watching. Prepare a replacement file and send SIGHUP to load and verify it; replacing the file alone leaves its already-loaded reader unchanged. A failed reload preserves the previous reader and policies. GeoIP is approximate and depends on database coverage, accuracy and freshness; it is not an identity or legal/compliance guarantee.

### `countries_deny`

Default: **`[]`**. At most **249** entries per policy. Each value must be an ISO 3166-1 alpha-2 country code or `XK` (Kosovo). Lowercase configuration is accepted and normalized to uppercase: `"gh"` becomes `"GH"`. Malformed and unrecognized codes reject startup; examples include `"USA"`, `"1A"` and `"ZZ"`.

```toml
[access]
geoip_database = "/etc/quikcast/GeoLite2-Country.mmdb"
countries_deny = ["US", "RU"]
```

A successfully resolved country in this list is denied. A country outside the list passes this category. Unknown and local addresses pass deny-only country policy; genuine runtime lookup/decoding failures fail closed. Other global/mount categories still apply.

### `countries_allow`

Default: **`[]`**. At most **249** entries per policy, with the same country-code validation and normalization as `countries_deny`. A nonempty list requires a successfully resolved country present in the list. A different country, absent country or local address fails. Deny wins if the resolved country appears in both country lists.

```toml
[access]
geoip_database = "/etc/quikcast/GeoLite2-Country.mmdb"

[[mounts]]
path = "/radio"
secret_file = "secrets/radio-source"

[mounts.access]
countries_allow = ["GH", "NG"]
```

Country lookup reads `country.iso_code`. It does not substitute `registered_country`, continent, city, subdivision or ASN. A database entry without a country is unknown even if other geographic fields exist.

### Unknown, local and failed lookups

The evaluator normalizes ip-location-db legacy `FX` to `FR` and `AC`/`TA` to `SH`; ambiguous legacy `AN` is unknown. It distinguishes a found country, an address absent from MMDB or a record without a country, a local address, and an actual runtime lookup failure.

Private, loopback, link-local, unspecified and multicast addresses are classified as local without MMDB lookup. This also includes IPv4 broadcast, the IPv4 zero network, shared address space `100.64.0.0/10`, and IPv6 unique-local addresses. IP rules still match these addresses normally.

- **Found country:** deny-list membership rejects; any nonempty allow list requires membership.
- **Unknown address/country:** a nonempty country allow list rejects; deny-only country policy passes.
- **Local address:** the same allow/deny-only behavior as unknown; there is no implicit bypass.
- **Runtime lookup/decoding failure:** any active country policy rejects, including deny-only policy. The internal reason distinguishes this from normal absence.

For example, `ip_allow = ["10.0.0.0/8"]` combined with `countries_allow = ["GH"]` still denies a private `10.x` client. Passing the IP allow requirement does not establish a country or waive its requirement. For a LAN-only mount, use IP restrictions without a country allow list unless rejecting local clients is intentional.

### Complete global, mount and fallback example

This example puts a global UA deny on every public playback request and a country allow requirement on the `/main` URL. The backup has its own direct-listener IP restriction:

```toml
listen = "127.0.0.1:8000"
admin_listen = "127.0.0.1:9090"
[trusted_proxies]
ips = []
providers = []

[access]
geoip_database = "/etc/quikcast/GeoLite2-Country.mmdb"
ip_deny = ["203.0.113.0/24"]
user_agent_deny = ["exact:blocked-client", "substring:python-requests"]

[[mounts]]
path = "/main"
fallback = "/backup"
secret_file = "secrets/main-source"
listener_limit = 32

[mounts.access]
countries_allow = ["GH", "NG"]

[[mounts]]
path = "/backup"
secret_file = "secrets/backup-source"
listener_limit = 32

[mounts.access]
ip_allow = ["10.0.0.0/8", "192.168.0.0/16", "fd00::/8"]
```

Create both source credential files before startup; source credentials are still required on mounts whose listeners are restricted. This example uses an explicit override and assumes the MMDB already exists; omit `geoip_database` to use the bundled copy. No proxy is trusted by default. If a controlled reverse proxy sits in front of the server, set the `trusted_proxies.ips` list to that infrastructure's actual addresses according to the proxy guide.

A GET or HEAD for `/main` passes global policy and `/main` policy **before** fallback resolution. If `/backup` supplies its media, `/backup`'s direct-listener policy is not applied to that internal serving step. A direct `/backup` request must pass global policy and `/backup`'s policy. The requested URL owns access policy; the selected serving mount owns media, listener permits and byte accounting. This separation prevents fallback from bypassing `/main` restrictions while preserving backup resource limits.

### Request order, public responses and lifecycle

For a configured continuous mount, Quikcast checks global policy first and mount policy second. Within each policy it checks IP deny, IP allow, country deny/allow, UA deny and UA allow. Any failure stops evaluation. An IP rejection skips country lookup. There are no ordered operator-defined firewall rules.

Denied public listeners receive **HTTP 403 Forbidden** with the generic GET body `Forbidden` followed by LF. HEAD has an empty body. Responses do not identify an IP rule, UA rule, country, database status or policy scope. Denials occur before creating listener records, joining rings or consuming global/serving-mount listener permits. Existing inbound connection limits and response-byte accounting still operate normally.

GET and HEAD evaluate the same access policy. An allowed HEAD retains existing source/fallback metadata behavior and creates no listener lease or successful listener/fallback admission count. Allowed GET still needs a usable source and available capacity; passing access policy does not guarantee a 200 response.

Drain preserves existing routing precedence: GET on a configured continuous mount returns **503 Server draining** before ACL evaluation. HEAD remains metadata-only during drain and still evaluates access policy. Already admitted sessions retain normal lifecycle behavior. Supported policy and database changes apply to new admissions after SIGHUP; there are no mutable ACL APIs.

Global policy also applies to public HLS GET/HEAD playlists and segments. Per-continuous-mount policy never applies to unrelated HLS streams. HLS OPTIONS/CORS behavior remains unchanged; already published HLS playback remains available during drain when global policy passes. There is no HLS-specific access table.

Listener ACLs do not apply to source ingest, `/api/metadata`, native management, private HLS producer operations or internal relay connections. Each keeps its existing authentication/trust model. A relay's downstream public listeners do evaluate the requested mount's ACL normally.

### Deduplication, bounds and inspection

Each IP allow/deny list has its own **10,000-entry** ceiling, counting inline and file rules together; each UA allow/deny list has its own **256-entry** ceiling; each country allow/deny list has its own **249-entry** ceiling. Global and every mount are bounded independently. The inline array is bounded as written; the combined IP list is bounded by distinct networks. An `ip_allow_file` or source `ip_allow_file` containing no rules is rejected at startup and reload, because an empty allow list would admit every address; an empty deny file is accepted. List files may start with a UTF-8 byte-order mark. Typed equivalent IP networks, identical UA rules and normalized country codes are deduplicated at startup. Overlapping networks remain separate. Each IP list file is additionally bounded to **1 MiB**.

The full configuration still has its **128 KiB** file ceiling. The **256-byte** UA value ceiling, **128 MiB** database ceiling and **2 million** country-validation-record ceiling are fixed implementation limits, not additional TOML settings.

Authenticated `/api/server` exposes the `listener-access-control` capability, global `access` inspection, `geoip_loaded` and `mount_access_enabled`. `/api/mounts` and individual mount inspection include each mount's own `access` object. The sanitized object contains `ip_allow_rules`, `ip_deny_rules`, `user_agent_allow_rules`, `user_agent_deny_rules`, `countries_allow` and `countries_deny`. IP/UA rule contents and the database filesystem path are omitted. Inspect both global and mount objects to understand the cumulative continuous policy.

Three fixed unlabeled counters are available through private `/metrics`: `listener_access_denied_ip_total`, `listener_access_denied_geo_total`, and `listener_access_denied_user_agent_total`. Access denials do not increment active listeners, successful listener admissions, fallback admissions or capacity/authentication rejection counters. These counters aggregate global/mount and public continuous/HLS rejection categories without IP, UA, country or mount labels.

Debug-level structured rejection logs contain the bounded requested path and typed reason. This feature does not log client IP, full UA or country values, and it does not log successful decisions. The normal `quikcast=info` filter suppresses this detail. Debug output uses the existing bounded nonblocking sink; it is diagnostics, not a durable audit trail.


## Source ingest IP access control {id="source-ingest-ip-access-control"}

Each continuous mount may optionally restrict inbound encoders with `[mounts.source_access]`. This is defense-in-depth **in addition to source authentication**. An allowed IP still needs that mount's correct username/password. A client with correct credentials but a denied IP cannot claim the mount.

Only `ip_allow`, `ip_deny`, `ip_allow_file` and `ip_deny_file` are accepted. There is no global `[source_access]` table, and no source User-Agent, country or MMDB field. Listener `[access]`/`[mounts.access]` and source `[mounts.source_access]` are separate policies. The file companions use the same syntax, merge, relative-path, reload and failure semantics as [`ip_allow_file` and `ip_deny_file`](#ip-list-files).

### `source_access.ip_allow`

Default: **`[]`**. At most **10,000 entries per mount**, counting distinct inline and file rules together. A nonempty list requires the encoder's canonical resolved client IP to match at least one exact address or CIDR. An empty or omitted list imposes no positive IP requirement.

```toml
listen = "127.0.0.1:8000"
admin_listen = "127.0.0.1:9090"
[trusted_proxies]
ips = []
providers = []

[[mounts]]
path = "/radio"
username = "source"
secret_file = "secrets/radio-source"

[mounts.source_access]
ip_allow = ["10.0.0.0/8", "203.0.113.20", "2001:db8:100::/48"]
```

Create the source credential file according to [Credentials and secret files](configuration.md#credentials-and-secret-files). Relative paths resolve beside the TOML file. Example public/documentation addresses illustrate syntax; replace them with your encoder origins. If testing directly on localhost, include `127.0.0.1` or `::1` as appropriate. This example intentionally does not include localhost in its allow list.

### `source_access.ip_deny`

Default: **`[]`**. At most **10,000 entries per mount**, counting inline and file rules together. Any matching deny rejects, even if the same address also matches `ip_allow`.

```toml
[[mounts]]
path = "/studio"
secret_file = "secrets/studio-source"

[mounts.source_access]
ip_allow = ["10.0.0.0/8"]
ip_deny = ["10.50.0.0/16"]
```

`10.20.1.5` passes this IP policy and proceeds to authentication. `10.50.1.5` is denied. A client outside `10.0.0.0/8` fails the allow requirement. Supplying only `ip_deny` permits other addresses to proceed to authentication.

Omitting `[mounts.source_access]`, declaring an empty table, or using two empty lists preserves existing source admission behavior. Place the table immediately after the owning mount's source fields, before another `[[mounts]]`. Once inside it, `username`, `secret_file`, `fallback` and `listener_limit` are not source-access fields and reject configuration. Return to a new mount/table header before configuring a different scope.

### Addresses, validation and normalization

Both fields reuse the listener ACL's typed IP/network parser. IPv4 and IPv6 exact addresses and CIDRs are accepted. Bare addresses behave as `/32` and `/128`; ordinary prefix ranges are **0–32** and **0–128**. CIDR host bits are masked; equivalent networks and exact-address representations are deduplicated. Overlapping CIDRs remain separate.

Invalid addresses, malformed IPv6, invalid prefixes and lists exceeding the 10,000-entry combined ceiling reject configuration **before binding**. The startup error identifies the mount, `source_access` field, list file with line number, invalid IP/CIDR or exceeded bound. Examples that reject include `999.1.1.1`, `10.0.0.0/99`, `hello` and `2001:db8::/200`. Hostnames, ports, reverse DNS, DNSBL and dynamic DNS rules are not supported.

IPv4-mapped IPv6 uses the same behavior as listener access: `::ffff:192.0.2.10` normalizes to IPv4 and matches `192.0.2.0/24`. Mapped CIDRs with prefixes 96–128 normalize to IPv4 prefixes 0–32; mapped prefixes below 96 reject configuration. Source matching uses this canonical identity, not raw forwarded strings.

### Trusted proxies and source identity

Source ingest already receives the canonical connection identity before either raw or framed admission. Source ACLs reuse that resolver. With no trusted peer, the source IP is the socket peer. An explicitly trusted proxy may supply a validated `X-Forwarded-For` chain; the resolved encoder address is then authoritative for the ACL and source inspection.

A forwarded header from an untrusted peer is ignored. Invalid/duplicate/oversized forwarded values retain the existing resolver behavior. There is no source-specific forwarded-header parser, `X-Real-IP` interpretation or PROXY-protocol support. See [TLS, reverse proxies and forwarded addresses](config-operations.md#tls-reverse-proxies-and-forwarded-addresses) for exact chain/header bounds.

For example, an encoder at `203.0.113.20` behind a trusted loopback HTTP proxy can be admitted by the earlier allow example when the `trusted_proxies.ips` list explicitly includes that proxy and the proxy forwards the client chain correctly. Without that trust, Quikcast evaluates the loopback peer, which does not match the example allow list. Do not broadly trust arbitrary networks to make a source pass its ACL.

Source ACL security depends on meaningful network identities and correct proxy configuration. It does not authenticate a person or device, and it does not replace credentials or transport protection.

### Admission, authentication and public errors

All inbound continuous encoder framing paths call the same admission gate. After existing shutdown/drain checks and mount lookup, the order is:

1. Evaluate source IP deny.
2. Require a source IP allow match when its list is nonempty.
3. Verify existing source credentials.
4. Apply existing relay ownership, supported-media and source admission rules.
5. Claim the source generation and begin ingest.

An ACL failure returns **403 Forbidden** with the generic body `Forbidden` followed by LF. It does not identify the matched rule, address, allow miss or denied network. A blocked client receives the same 403 whether its credentials are correct, wrong or absent, because ACL runs before authentication. An allowed client with incorrect credentials retains the existing **401** authentication failure. An allowed authenticated second source retains the existing **409** duplicate-source behavior. The one-active-source-per-mount rule is unchanged.

The check precedes `Mount::claim`, generation permits, parser construction, rings, source leases and active ownership. Rejected attempts do not advance the mount's generation number or allocate source media state. Normal HTTP connection/handshake resources already exist; this is not a pre-TCP firewall.

Drain remains authoritative: a parsed source request during drain receives the existing **503 Server draining** response before ACL/authentication, even if its IP would also be denied. Shutdown retains its existing precedence. ACLs do not interrupt a source already admitted before a lifecycle transition.

### PUT, legacy SOURCE and Expect

The same source policy applies to HTTP PUT, legacy Icecast-compatible SOURCE, raw continuous uploads, and supported Content-Length/chunked PUT bodies. SOURCE's existing raw-only framing restriction remains unchanged.

For a blocked `Expect: 100-continue` source, both raw and framed paths send the final 403 **without first sending 100 Continue**. The encoder need not supply a media body to receive the rejection. The raw handshake writes its existing 100/200 replies only after admission; the framed path checks admission before polling the HTTP body. Allowed encoders retain their existing Expect behavior.

An encoder may send bytes eagerly with its headers. Existing bounded HTTP preface buffering can receive those bytes before the decision, but denial still occurs before any source generation/parser/ring is admitted.

### Listener, fallback, relay and HLS isolation

A source ACL belongs only to the mount the encoder is attempting to claim. Denying an encoder on `/main` does not deny `/backup` sources or change `/main -> /backup` listener fallback. Public listeners use listener policy, even when their IP would fail the serving mount's source ACL.

Both scopes can be configured on one mount:

```toml
[access]
geoip_database = "/etc/quikcast/GeoLite2-Country.mmdb"

[[mounts]]
path = "/radio"
secret_file = "secrets/radio-source"

[mounts.access]
countries_allow = ["GH", "NG"]

[mounts.source_access]
ip_allow = ["203.0.113.20"]
```

Here listeners must pass the country policy; the encoder must match its explicit IP and pass source authentication. Listener country/UA restrictions do not apply to the encoder, and source IP restrictions do not apply to listeners.

Internal relay producers bypass the inbound encoder gate and keep their existing ownership model. The upstream server's address is not evaluated against `source_access`, and even an all-address deny cannot prevent an internal relay from claiming its configured mount. An inbound encoder that passes the ACL still encounters the existing relay-exclusive ownership rejection where applicable.

`/api/metadata`, native management, public HLS playback, private HLS producer operations and outbound HTTP are outside this source ACL. Metadata updates retain source-credential authorization independently of the caller's eligibility to connect as an encoder. HLS retains its separate authentication and listener-policy behavior.

### Management, counters, logs and reload

Authenticated mount inspection includes `source_access` with `ip_allow_rules` and `ip_deny_rules` counts after normalization/deduplication. Omitted or empty policy appears as two zero counts. Rule contents, credentials and secret paths are not exposed. `/api/server` includes capability **`source-ip-access-control`**; there is no source ACL mutation endpoint.

The fixed unlabeled metric **`source_access_denied_ip_total`** counts inbound ACL rejections. Debug-level structured logs contain the bounded mount path and typed `IpDenied` or `IpNotAllowed` reason. They do not include passwords, Authorization headers, secret-file paths or raw forwarded-header values. Source ACL logging follows the existing listener rejection approach; the default info filter suppresses scanner detail.

A source ACL rejection increments its own denial counter without incrementing authentication failures, source authentication timing, successful source connections, active sources/listeners, fallback admissions or capacity/authentication rejection accounting. Existing connection and response-byte accounting still operate. An allowed-IP credential failure remains separately visible in existing authentication accounting.

All lists are immutable within a published snapshot. Editing source rules requires **SIGHUP** or restart to apply; a successful reload affects new admissions and preserves connected sources. There is no global source policy, source UA/GeoIP filtering, hostname matching, policy mutation API, watcher, takeover, source priority or standby behavior in this configuration model. The full TOML file retains its 128 KiB ceiling.

### Complete local setup: permitted encoder and public listeners

This example allows direct localhost encoders on `/radio` while leaving listener access unrestricted. Save it as `secrets/source-acl/quikcast.toml` in a **new** local setup directory:

```toml
listen = "127.0.0.1:8000"
admin_listen = "127.0.0.1:9090"
log_filter = "quikcast=info"
[trusted_proxies]
ips = []
providers = []

[management]
token_file = "management-token"

[[mounts]]
path = "/radio"
username = "source"
secret_file = "radio-source"

[mounts.source_access]
ip_allow = ["127.0.0.1", "::1"]
ip_deny = []
```

The source and management files resolve beside this configuration, so create `secrets/source-acl/radio-source` and `secrets/source-acl/management-token`. Generate each separately:

```sh
mkdir -p secrets/source-acl
chmod 700 secrets/source-acl
umask 077
openssl rand -hex 32 > secrets/source-acl/radio-source
openssl rand -hex 32 > secrets/source-acl/management-token
```

Use these generation commands only for a fresh setup: repeating them overwrites credentials. The source secret and management token serve separate scopes. The public binding above is IPv4 loopback; the `::1` rule is useful if you later use an IPv6 loopback binding, but adding an ACL entry does not itself open another listener.

Build and start from the repository root:

```sh
cargo build --locked
./target/debug/quikcast --config secrets/source-acl/quikcast.toml
```

Stop an existing instance on these ports before starting this example. Keep daemon stdout in its terminal or a draining collector, as described under `log_filter`.

In another terminal, run an externally encoded MP3 stream:

```sh
QUIKCAST_SOURCE_PASSWORD=$(cat secrets/source-acl/radio-source)
ffmpeg -nostdin -hide_banner -re -stream_loop -1 \
  -i fixtures/icecast/2.5.0/tone.mp3 \
  -c:a copy -content_type audio/mpeg -f mp3 \
  "icecast://source:${QUIKCAST_SOURCE_PASSWORD}@127.0.0.1:8000/radio"
unset QUIKCAST_SOURCE_PASSWORD
```

FFmpeg is optional test/encoder tooling; Quikcast itself does not launch it. The generated hexadecimal credential is suitable for this URL form. Do not copy real credential-bearing encoder URLs into shared logs or screenshots. Stop FFmpeg with Ctrl+C; then the shell unsets the variable. For BUTT, configure Icecast, host `127.0.0.1`, port `8000`, mount `/radio`, username `source`, and the source-file contents as the password.

While the source is sending, open `http://127.0.0.1:8000/radio` in a player or inspect its headers:

```sh
curl --head http://127.0.0.1:8000/radio
```

The listener need not match `source_access`: its own playback policy is separate. This HEAD returns media headers without allocating a listener lease. Before an encoder is active, the same listener request normally returns 404; source ACL configuration does not generate audio.

### Multiple stations with different encoder origins

Declare each station's source rules explicitly. A missing source table on one mount does not inherit another mount's rules:

```toml
listen = "127.0.0.1:8000"
admin_listen = "127.0.0.1:9090"
[trusted_proxies]
ips = []
providers = []

[[mounts]]
path = "/studio"
secret_file = "secrets/studio-source"

[mounts.source_access]
ip_allow = ["10.20.0.0/16"]
ip_deny = ["10.20.50.0/24"]

[[mounts]]
path = "/remote"
secret_file = "secrets/remote-source"

[mounts.source_access]
ip_allow = ["203.0.113.20", "2001:db8:100::20"]

[[mounts]]
path = "/credentials-only"
secret_file = "secrets/credentials-only-source"
# No source_access: normal source credentials/admission only.
```

These are policy examples, not a networking deployment: the loopback binding above still needs a deliberately configured proxy or a changed public binding before remote encoders can reach it. NAT can make several encoders share a single observed origin. Authorize the actual address Quikcast resolves in your deployment, not an encoder's private address if an untrusted NAT/proxy hides it.

### Safely checking allow, deny and authentication behavior

Use an isolated local instance and disposable credentials for policy rehearsal. Prepare the complete local example above, connect the encoder and establish normal playback first. Then edit only the intended mount's source policy and send SIGHUP to that daemon. Do not treat a file edit as applied while the process is still running.

For a localhost denial, change the local example's deny list to `ip_deny = ["127.0.0.1"]`. Keep `ip_allow` containing localhost to verify deny precedence. FFmpeg should receive 403 despite having the correct source credential. Mount inspection should report no installed source. Revert the deny and send SIGHUP to restore admission for new connections.

For an allow-list miss, use `ip_allow = ["203.0.113.20"]` with `ip_deny = []` on the same direct-loopback setup. Localhost now receives 403 because it cannot establish allow membership. Restore the localhost allow rule and send SIGHUP before testing a deliberately incorrect password; that attempt should retain the normal 401 credential failure.

To check blocked Expect behavior without uploading media, use a denied local policy and send headers declaring an outstanding body:

```sh
QUIKCAST_SOURCE_PASSWORD=$(cat secrets/source-acl/radio-source)
curl --verbose --max-time 5 --request PUT \
  --user "source:${QUIKCAST_SOURCE_PASSWORD}" \
  --header 'Content-Type: audio/mpeg' \
  --header 'Content-Length: 4096' \
  --header 'Expect: 100-continue' \
  http://127.0.0.1:8000/radio
unset QUIKCAST_SOURCE_PASSWORD
```

Run this probe only against the intentionally denied policy. Expect a final **403** and no preceding **100 Continue**. An allowed policy would proceed toward body admission; this header-only probe does not provide a valid 4096-byte upload. Verbose output may include authentication material, so keep it private. Existing initial parser limits still reject malformed headers before source ACL evaluation.

### Inspecting the applied policy and denial accounting

With the local example's management token, query the applied mount configuration:

```sh
{ printf 'Authorization: Bearer '; cat secrets/source-acl/management-token; } |
  curl --fail --silent --show-error --header @- \
    http://127.0.0.1:9090/api/mounts/radio
```

For the original local example, its `source_access` object contains `"ip_allow_rules": 2` and `"ip_deny_rules": 0`. Counts describe deduplicated startup configuration, not how many requests matched. The same snapshot's `source` indicates active ownership independently of the policy counts. Source inspection at `/api/sources/radio` shows the existing connection identity when a source is installed.

Check the fixed rejection counter separately:

```sh
curl --silent --show-error http://127.0.0.1:9090/metrics |
  rg '^source_access_denied_ip_total '
```

Repeated denied attempts increase this counter while successful source-admission counts remain unchanged. Counters reset on restart, so compare measurements within one running instance. The counter aggregates all mounts and does not identify a specific address or rule. If more detail is needed during a local diagnosis, start with `QUIKCAST_LOG=quikcast=debug` and inspect the typed source rejection reason; return to the normal info filter afterward.

### Interpreting failures during setup

- **Startup configuration failure:** check the named mount/field, numeric address, prefix, list bounds and TOML table placement. The server does not partially enable a valid subset of a bad list.
- **403 on encoder upload:** check the source IP policy and resolved origin first. Correcting credentials cannot bypass an ACL denial.
- **401 on encoder upload:** the IP gate passed; check the source username/password and its configuration-relative secret-file path.
- **409 on encoder upload:** the gate and credentials passed, but existing source/relay ownership prevents the claim. ACL changes do not replace the current source.
- **503 with `Server draining`:** drain won before ACL/authentication. A static policy edit does not undrain the process; restart according to the lifecycle procedure.
- **404 on listener playback:** check source availability, requested path and any fallback. A source rejected by ACL cannot supply media, but its ACL does not directly reject listener GET/HEAD.
- **Allowed proxy clients still receive 403:** confirm the actual proxy peer is explicitly trusted and forwards a valid client chain. Inspect the canonical connection address on a controlled admitted source. Do not add a broad trust CIDR merely to make the test pass.


