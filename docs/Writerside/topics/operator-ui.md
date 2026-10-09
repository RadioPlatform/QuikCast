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

The username must contain 1–64 printable non-space ASCII bytes. The password file must contain 1–512 UTF-8 bytes after removing one terminal LF or CRLF. File reads are bounded to 515 bytes, performed only during startup/reload preparation, and errors do not reveal the path. Relative paths resolve beside the configuration file. Use a strong unique password and restrict file permissions. Missing, unreadable, empty, oversized or invalid credentials reject private-mode startup/reload; there is no public fallback.

Use HTTPS in production, normally with an external TLS proxy, and keep the operator origin behind an administrative network boundary. Quikcast does not terminate TLS here. Cookies have `Secure` by default even when Quikcast receives HTTP from the TLS proxy; forwarded protocol headers are not trusted to weaken that flag. For disposable local HTTP testing only, set `secure_cookie = false`. Serve private UI and its endpoints from the same origin and proxy the complete `/ui` subtree. Avoid hosting untrusted applications on the operator origin.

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
- `GET /ui/app.js`, `GET /ui/style.css` and `GET /ui/uikit.min.css`: embedded static assets when enabled.
- `/ui/api/*`: a restricted session-authenticated presentation adapter to the existing management dispatcher. Reads cover server, stats, mounts/detail, relays, HLS streams/renditions and paginated current listeners. It never accepts a management Bearer token as a substitute for a UI session.

When disabled, **every** `/ui` route, including assets, returns 404 and the active snapshot holds no console/session state. Public mode exposes no login/logout, session, private data or mutation endpoints. There are no dashed UI routes and no CORS allowances.

The private console includes Overview, Mounts, mount detail, Relays, HLS and rendition details, Listeners and System. Listener browsing selects the requested mount and fetches 100 entries at a time using existing cursor pagination. HLS-disabled and empty states are explicit. Technical identifiers and raw units are retained. Tables scroll horizontally on narrow screens; buttons/forms have labels and visible keyboard focus.

Available controls are source disconnect with expected generation, listener disconnect, relay reconnect with expected revision, and the existing one-way server drain. The browser confirms these actions. All go through the **same management dispatcher and domain methods** used by the native API; no separate lifecycle implementation exists. Relay stop, HLS producer mutations and configuration changes are not exposed by the UI adapter.

## Sessions and request protection

Session IDs and CSRF tokens each use 32 cryptographically random bytes. Sessions live only in a process-local map, with a hard ceiling of 128 and a fixed one-hour lifetime measured with a monotonic clock. Expiry does not slide with polling. Cleanup visits at most 128 entries on session access/login; a full live store rejects new login with 503. Re-login replaces the caller's existing session. Restart clears all sessions; no session database or session usage metrics exist.

The cookie is `quikcast_ui`, scoped to `/ui`, `HttpOnly`, `SameSite=Strict`, `Max-Age=3600`, and `Secure` by default. Logout removes the server entry and clears the cookie. Login globally permits five attempts per second, with fixed bounded state and no IP tracking, bans or lockout workflow. SHA-256 normalizes the loaded secret and candidate to fixed-size digests for constant-time comparison using `subtle`; this is an in-memory comparison representation, not a password storage/hashing scheme. No UI credential/session/token is logged or included in management output.

Login requires JSON and `X-Quikcast-UI: 1`, which a cross-origin browser cannot send without a successful CORS preflight. Authenticated mutations additionally require the session's `X-CSRF-Token`; cross-site Fetch Metadata requests are rejected. There are no UI CORS/preflight grants. SameSite is additional protection. Private reads require a valid session. Private HTML and all responses use `no-store`, CSP restricts scripts/styles/connections to self, and `nosniff`, `no-referrer` and frame-ancestor protection are set. Rendering uses text nodes, never HTML injection.

## SIGHUP and updates

Enablement, mode, username, password-file path/content, `secure_cookie` and `public_mounts` participate in the existing atomic SIGHUP preparation and pointer publication. The unchanged password path is reread each time. A failed reload retains the entire active configuration, credentials and sessions.

An unchanged effective UI configuration reuses its session store. Any effective UI change, including password rotation, username, mode, allowlist, cookie policy or enablement, invalidates the old sessions for subsequent requests. Private-to-public transitions expose only the public representation; returning to private requires login. Requests already executing use their coherent request snapshot, as existing management requests do. No router rebuild or restart is needed for UI fields. Fixed TTL/count/rate limits are not configurable in v1.

The frontend polls every three seconds after completion of the previous update. Only one update/action is active at a time; requests have an eight-second timeout. Hidden pages stop polling. Failed updates clear previous values and show an error. A 401 clears private state and returns to `/ui`; pagehide also clears private content to avoid restored browser-cache display. Logout removes visible operational state. No history, charts, WebSockets or SSE are added.

## Build and validation

The public status page uses a centered layout with explicit server health, source/listener counts, readable uptime and a public stream table. An empty allowlist displays “No streams are shared publicly”; server health is separate from stream availability.

The maintainable frontend consists of ordinary static HTML, CSS and JavaScript. UIkit 3.25.26 supplies the design language through a pinned, vendored MIT-licensed CSS distribution (`ui/vendor/`). Tables, navigation, buttons, forms and confirmations use UIkit classes with a compact local theme. The private console has a sidebar on desktop and wrapped navigation on mobile. Its overview groups live source/listener/relay/HLS counts above traffic, delivery and access counters, with readable uptime and refresh information. UIkit JavaScript and icons are not loaded; native controls and existing application logic handle behavior. The CSS is served from `/ui/uikit.min.css` under the same enabled/disabled and security policy as other assets. Those files are already the static build output; there is no transpilation or bundling step. Rust `include_bytes!` embeds six files and makes missing assets a compile error. All assets use `no-store` caching because paths are not fingerprinted. Updating embedded files requires rebuilding/restarting the binary.

Cargo alone builds the deployable binary. For frontend development checks, Node/npm are required only on the developer machine:

```sh
npm --prefix ui ci --ignore-scripts
npm --prefix ui run format:check
npm --prefix ui run lint
npm --prefix ui test
npm --prefix ui run build
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all
```

After `npm ci`, `npm run vendor` refreshes the committed CSS and license from the pinned package; `npm run build` verifies the CSS matches that package. No npm installation is needed to build or run the Rust binary.

The build verifier rejects empty/missing assets and external HTTP references. Frontend tests verify non-overlapping polling, hidden-page behavior, failure clearing, session expiry handling and the self-hosted rendering contract. Rust tests exercise disabled routes, exact public schema allowlists, config errors, login/cookie/CSRF/logout, session bounds/expiry, safe reload/rotation, lifecycle actions and live streaming. HLS regression coverage also polls UI status while testing all supported containers.

## Scope

This console has no accounts, roles, teams, station/mount provisioning, configuration/TOML editor, secrets UI, library, AutoDJ, playlists, scheduling, history/analytics storage, billing or platform integration. It does not add per-mount drain, mount aliases, optimization or capacity testing. Management and streaming remain independently usable if the browser UI fails.
