# Embedded operator UI

The optional console presents current streaming-server state and existing management controls. It is disabled by default and ships inside the Quikcast binary. No frontend service, Node runtime, database, CDN or external fonts are needed.

## Enable private mode

```toml
[ui]
enabled = true
mode = "private"
username = "admin"
password_file = "/run/secrets/quikcast-ui-password"
# secure_cookie = true # default; production requires HTTPS termination
# public_mounts = ["/radio.mp3"] # optional explicit consent to disclose names
```

Open `/ui` on either configured Quikcast listener. Private mode presents a login form, then the operator console. There is one operator identity; it is separate from source, HLS producer and management Bearer credentials. Enabling the UI does not open `/api` on the streaming listener or change the management listener's authentication.

The username must contain 1–64 printable non-space ASCII bytes. The password file must contain at least 15 Unicode characters excluding leading/trailing whitespace and at most 512 UTF-8 bytes after removing one terminal LF or CRLF. Padding remains significant when authenticating. Whitespace-only passwords, repeated single characters and a small list of obvious common passwords are rejected. Use a strong unique password; this validation is not an entropy guarantee or a complete breached-password check. File reads are bounded to 515 bytes and performed only during startup/reload preparation. Relative paths resolve beside the configuration file. Restrict file permissions. Missing, unreadable, weak, oversized or invalid credentials reject private-mode startup/reload; a failed reload preserves the active credentials and sessions.

Use HTTPS in production, normally with an external TLS proxy, and keep the operator origin behind an administrative network boundary. Terminate TLS with the proxy, or let Quikcast do it with [`[tls]`](configuration-reference.md#tls). Cookies have `Secure` by default even when Quikcast receives HTTP from the TLS proxy; forwarded protocol headers are not trusted to weaken that flag. For disposable local HTTP testing only, set `secure_cookie = false`. Serve private UI and its endpoints from the same origin and proxy the complete `/ui` subtree. Avoid hosting untrusted applications on the operator origin.

## Public mode and disclosure boundary

```toml
[ui]
enabled = true
mode = "public"
public_mounts = ["/radio.mp3"]
```

`/ui` displays the small public status page without login. `/ui/status` is unauthenticated in **both** modes. Leave `public_mounts` empty to disclose no mount identifiers. Each entry must name a configured mount; listing a name is deliberate consent to publish that mount's availability, codec, content type and listener count, including for an offline mount. This disclosure does not grant playback access or bypass existing signed-URL/ACL policies.

The status response is constructed as separate typed Rust structs; it never serializes the management snapshot. Its entire schema is:

```json
{
  "version": "0.1.0",
  "state": "running",
  "uptime_ms": 12345,
  "active_sources": 1,
  "listeners": 4,
  "hls_available": false,
  "mounts": [
    {
      "mount": "/radio.mp3",
      "available": true,
      "codec": "mp3",
      "content_type": "audio/mpeg",
      "listeners": 4
    }
  ]
}
```

`state` is `running`, `draining` or `shutting_down`. Codec/content type are null when there is no source. Counts are current process totals, including mounts outside the public allowlist. HLS availability reports whether any rendition advertises segments; HLS stream names are not publicized by this endpoint. These are current observations, not an atomic multi-domain transaction or a playback guarantee.

The public representation excludes IPs, listener identifiers, User-Agents, origins, upstream URLs, source metadata, credentials, auth/signing settings, ACLs, denial counters, config/secret paths, raw errors, generations, management URLs and actions. Frontend hiding is not part of this security boundary.

## Routes and pages

- `GET /ui`: public status, private login, or authenticated console according to mode/session.
- `GET /ui/status`: the separately sanitized public schema.
- `POST /ui/login`: bounded JSON username/password login in private mode.
- `POST /ui/logout`: invalidate the current private session and expire its cookie.
- `GET /ui/session`: authenticated per-session CSRF token, with `no-store` caching.
- `GET /ui/app.js` and `GET /ui/style.css`: embedded static assets when enabled.
- `/ui/api/*`: a restricted session-authenticated presentation adapter to the existing management dispatcher. Reads cover server, stats, mounts/detail, relays, HLS streams/renditions and paginated current listeners. It never accepts a management Bearer token as a substitute for a UI session.

When disabled, **every** `/ui` route, including assets, returns 404 and the active snapshot holds no console/session state. Public mode exposes no login/logout, session, private data or mutation endpoints. There are no dashed UI routes and no CORS allowances.

The private console includes Overview, Mounts, mount detail, Relays, HLS and rendition details, Listeners and System. Listener browsing selects the requested mount and fetches 100 entries at a time using existing cursor pagination. HLS-disabled and empty states are explicit. Mounts and relays support local text filtering. Filters, focus, open diagnostics and listener pagination persist during polling. Byte totals and durations use readable units; exact byte counters are available on hover and in diagnostics. Technical identifiers remain exact. Tables scroll horizontally on narrow screens; buttons/forms have labels and visible keyboard focus.

Available controls are source disconnect with expected generation, listener disconnect, relay reconnect with expected revision, and the existing one-way server drain. The browser confirms these actions. All go through the **same management dispatcher and domain methods** used by the native API; no separate lifecycle implementation exists. Relay stop, HLS producer mutations and configuration changes are not exposed by the UI adapter.

## Sessions and request protection

Session IDs and CSRF tokens each use 32 cryptographically random bytes. Sessions live only in a process-local map, with a hard ceiling of 128 and a fixed one-hour lifetime measured with a monotonic clock. Expiry does not slide with polling. Cleanup visits at most 128 entries on session access/login; a full live store rejects new login with 503. Re-login replaces the caller's existing session. Restart clears all sessions; no session database or session usage metrics exist.

The cookie is `quikcast_ui`, scoped to `/ui`, `HttpOnly`, `SameSite=Strict`, `Max-Age=3600`, and `Secure` by default. Logout removes the server entry and clears the cookie. Login permits five attempts per one-second window per validated client IP. Forwarded identity is used only through configured trusted proxies; IPv4-mapped IPv6 addresses share their IPv4 limit. Tracking retains at most 256 clients, discards expired windows and evicts the oldest window when full, so table saturation does not lock out previously unseen clients. Clients behind the same NAT share a limit; configure trusted proxy identity correctly when appropriate. This bounded table does not prevent a distributed attacker from rotating many IPs. At most 32 login bodies are processed concurrently, each with the existing five-second deadline and 2,048-byte ceiling; excess concurrent requests receive 503 and do not queue without bound. SHA-256 normalizes the loaded secret and candidate to fixed-size digests for constant-time comparison using `subtle`; this is an in-memory comparison representation, not a password storage/hashing scheme. No UI credential/session/token is logged or included in management output.

Login requires JSON and `X-Quikcast-UI: 1`, which a cross-origin browser cannot send without a successful CORS preflight. Authenticated mutations additionally require the session's `X-CSRF-Token`; cross-site Fetch Metadata requests are rejected. There are no UI CORS/preflight grants. SameSite is additional protection. Private reads require a valid session. Private HTML and all responses use `no-store`, CSP restricts scripts/styles/connections to self, and `nosniff`, `no-referrer` and frame-ancestor protection are set. Rendering uses text nodes, never HTML injection.

## SIGHUP and updates

Enablement, mode, username, password-file path/content, `secure_cookie` and `public_mounts` participate in the existing atomic SIGHUP preparation and pointer publication. The unchanged password path is reread each time. A failed reload retains the entire active configuration, credentials and sessions.

An unchanged effective UI configuration reuses its session store. Any effective UI change, including password rotation, username, mode, allowlist, cookie policy or enablement, invalidates the old sessions for subsequent requests. Private-to-public transitions expose only the public representation; returning to private requires login. Requests already executing use their coherent request snapshot, as existing management requests do. No router rebuild or restart is needed for UI fields. Fixed TTL/count/rate limits are not configurable in v1.

The frontend polls every three seconds after completion of the previous update. Only one update/action is active at a time; requests have an eight-second timeout. Hidden pages stop polling. Failed updates clear previous values and show an error. A 401 clears private state and returns to `/ui`; pagehide also clears private content to avoid restored browser-cache display. Logout removes visible operational state. No history, charts, WebSockets or SSE are added.

## Interface

The public status page displays server health, source and listener counts, uptime and public streams. An empty public stream list displays “No streams are shared publicly”. The private console includes source, listener, relay and HLS information, plus connection controls.

The interface is included in the binary. Updating it requires installing a newer binary and restarting Quikcast.

## Scope

This console has no accounts, roles, teams, station/mount provisioning, configuration/TOML editor, secrets UI, library, AutoDJ, playlists, scheduling, history/analytics storage, billing or platform integration. It does not add per-mount drain, mount aliases, optimization or capacity testing. Management and streaming remain independently usable if the browser UI fails.

## UI development

The interface uses vanilla JavaScript and Tailwind CSS, compiled locally and embedded in the Rust binary. From `ui/`, run `npm ci`, then `npm run build` after changing `theme.css`, HTML or JavaScript. Commit the generated `style.css` so Rust builds and release binaries need no Node.js installation or network assets. Run `npm run format:check`, `npm run lint`, `npm test` and `cargo test --test ui` before shipping changes.
