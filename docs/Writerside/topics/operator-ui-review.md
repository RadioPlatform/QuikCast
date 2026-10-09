# Embedded operator UI completion review

Completed locally on 9 October 2026. This milestone adds an optional console to the streaming server. It does not introduce a management platform.

1. **Final configuration.**

   ```toml
   [ui]
   enabled = true
   mode = "private"
   username = "admin"
   password_file = "/run/secrets/quikcast-ui-password"
   # secure_cookie = true
   # public_mounts = ["/radio.mp3"]
   ```

   `enabled` defaults to false, `mode` to private, `secure_cookie` to true and `public_mounts` to an empty allowlist. Credentials are required only for enabled private mode. Public mode needs only `enabled = true` and `mode = "public"`.

2. **Enabled/disabled behavior.** Disabled mode returns 404 for the whole `/ui` subtree, including login/logout/status/assets, and stores no console/session state. Enabled routing is evaluated from the active immutable reload snapshot on both listeners.

3. **Public/private semantics.** Public mode renders only status and has no session/private/mutation endpoints. Private `/ui` renders login or the operator console according to session validity. `/ui/status` remains deliberately public in either enabled mode. Invalid private configuration never falls back to public.

4. **Route inventory.** `GET /ui`, `GET /ui/status`, `GET /ui/app.js`, `GET /ui/style.css`, `GET /ui/uikit.min.css`; private `POST /ui/login`, `POST /ui/logout`, `GET /ui/session`; authenticated adapter reads `/ui/api/server`, `/stats`, `/mounts`, `/mounts{mount}`, `/relays`, `/hls`, HLS stream/rendition details and `/listeners?mount=...&limit=...&after=...`. Mutations are `DELETE /ui/api/sources{mount}?generation=...`, `DELETE /ui/api/listeners/{id}`, `POST /ui/api/relays{mount}?revision=...`, and `POST /ui/api/server/drain`. The `/ui/api` prefix applies to every abbreviated read path above. No dashed paths, config routes or producer routes are added.

5. **Public status schema.** Exactly `version`, `state`, `uptime_ms`, `active_sources`, `listeners`, `hls_available`, `mounts`. Each allowlisted mount contains exactly `mount`, `available`, `codec`, `content_type`, `listeners`. Availability requires a started/streaming source. HLS availability means a rendition advertises segments. See the guide for the JSON example.

6. **Sanitization boundary.** Separate typed `PublicStatus`/`PublicMount` Rust structs whitelist fields. Public JSON never serializes management state. Tests assert exact top-level and mount keys plus absence of sensitive identities, origins, policy/auth details, secret paths, generations, errors and management material. Mount disclosure requires explicit existing-name allowlisting. Aggregate source/listener counts still include all mounts.

7. **Private login.** Labeled HTML username/password form posts bounded JSON. Loaded credentials are compared as fixed-size SHA-256 digests with `subtle` constant-time equality. This is an ephemeral comparison representation of a file-backed raw secret; no password-storage workflow or account system is added. Browser Basic Auth is not used. The bounded global login limit is five attempts per second.

8. **Session design/bounds.** Cryptographically random 256-bit IDs and separate 256-bit CSRF tokens. Process-local map, maximum 128 sessions, one-hour fixed monotonic TTL, bounded cleanup. Full live stores reject login; expired entries are reclaimed; logout invalidates the entry; restart clears everything. Unit tests fill the store, reject overflow and exercise expiry/reclamation.

9. **Cookie/CSRF security.** `HttpOnly`, `SameSite=Strict`, `/ui` path, one-hour Max-Age, Secure by default. Login requires JSON plus a non-simple custom header; mutations require that header plus the session CSRF token and reject cross-site Fetch Metadata. No UI CORS grants. CSP, no-store caching, nosniff, no-referrer and frame-ancestor protection apply. DOM rendering uses text nodes. Failed authentication clears operational content and returns to login.

10. **Credential loading/SIGHUP.** Startup and every reload read the bounded password file, even at an unchanged path. It must contain 1–512 UTF-8 bytes after one terminal LF/CRLF is removed. Invalid private secrets reject preparation and retain active credentials/sessions. All UI configuration fields reload atomically. Unchanged effective UI config preserves sessions; any effective change, including credentials/mode/enablement/allowlist/cookie policy, resets them. In-flight requests retain their coherent snapshot.

11. **Embedded assets.** Six static files use Rust `include_bytes!`. Missing files fail compilation. Deployment stays one binary; UI assets are served only while enabled. Non-fingerprinted assets and HTML use no-store rather than immutable caching. Asset MIME/CSP/cache contracts have integration coverage.

12. **Frontend choice.** Plain HTML/CSS/JavaScript is sufficient for six current-state sections, a login form, dense tables and four actions. Sources are already static output; UIkit 3.25.26 supplies CSS design components; no bundler/transpiler is needed. A development-only Node verifier validates embedding inputs. Pinned ESLint/Prettier dev dependencies provide reproducible checks. Node/npm are not deployment dependencies.

13. **Management reuse.** The session adapter restricts the allowed read/action routes, rewrites their prefix internally and calls the existing management dispatcher. It does not make an HTTP call or attach/expose a management token. Existing source generation, listener cancellation, relay revision and drain domain semantics are unchanged. Native `/api` remains admin-listener-only and Bearer authenticated.

14. **Pages.** Public status, private login, Overview, Mounts, mount detail, Relays, HLS with rendition details, paginated current Listeners, System. No history or fake/stale data. HLS-disabled/empty states are explicit. HLS u64 identifiers and large counters retain exact decimal digits instead of rounding through JavaScript Number.

15. **Controls.** Source disconnect, listener disconnect, relay reconnect and one-way server drain. An opaque, labeled native HTML dialog confirms or cancels an action without browser-blocking JavaScript dialogs. Focus starts on Cancel; keyboard behavior is native. Generation/revision preconditions are reused. Action failures remain visible across successful background refreshes.

16. **Polling.** A three-second timer is scheduled after completion. Only one update/action runs at a time, eight-second request timeout, no hidden-page polling or unbounded task creation. Mutations/confirmations suspend refresh. Focus is restored to matching controls during updates. Tests verify concurrency, timer count, hidden pages, error clearing and cancellation.

17. **Visual system.** Single light theme with compact system typography, neutral borders/separators, modest 3px button/dialog corners, monospace technical identifiers and horizontally scrollable tables. Error/destructive-action colors carry meaning. Visual review found no gradients, glass, hero copy, giant KPI cards, charts, pills or dashboard-template decoration. A 390px narrow viewport remained usable, with navigation wrapping and tables scrolling.

18. **External runtime dependencies.** Asset verification and frontend tests passed without runtime network access. HTML/scripts/theme CSS have no external URLs, inline scripts, CDN/font/icon/analytics references or unsafe HTML sinks. The vendored UIkit copyright header includes its project URL; it performs no network request. Browser console error inspection returned no errors. Everything is embedded/self-hosted.

19. **Automated results.** `cargo test --all`: **217 passed**, zero failed/ignored (128 library, 9 HLS, 24 relay, 6 reload, 44 streaming, 6 UI integration). Frontend: **8 passed**. New Rust UI coverage consists of 3 unit and 6 integration tests; one existing HLS regression also polls status while checking all containers. Strict `cargo clippy --all-targets --all-features -- -D warnings`, Rust formatting, frontend formatting/lint/build and `git diff --check` passed. Logs are local generated evidence under `evidence/operator-ui`.

20. **Manual public evidence.** A real debug daemon on disposable loopback ports served `/ui` and `/ui/status` with two live MP3 sources (one relay), a listener and published MPEG-TS HLS media. Public output contained only the documented schema; upstream query material and connection identities were absent. Saved sanitized response: `evidence/operator-ui/public-status.json`. SIGHUP changed the same daemon to private mode and displayed login.

21. **Manual private evidence.** Browser login loaded populated Overview/Mounts/detail/Relays/HLS/renditions/Listeners/System pages. Confirmed source disconnect showed source removal and `administrative_disconnect = 1`; fixture reconnection created a successor generation. Relay cancellation and confirmed reconnect were exercised; connected timestamp changed. Listener disconnect removed the old live ID and the disposable fixture reconnected. Server drain showed `draining` while existing sources remained active. Logout returned to login and removed private content. Tests separately cover stale-generation/revision conflicts, hostile CSRF, expiry, rotation and failed reload retention.

22. **Screenshots.** Eight representative local JPEG captures are saved for completion review only: `public-status.jpg`, `login.jpg`, `overview.jpg`, `mounts.jpg`, `mount-detail.jpg`, `relays.jpg`, `hls.jpg`, `listeners.jpg`, under `evidence/operator-ui`. They are generated evidence excluded by the repository's existing evidence ignore policy; no screenshot facility is added to runtime. The public capture excludes private identities; private captures contain only disposable test identities.

23. **Documentation.** [Operator guide](operator-ui.md), this completion review, README entry, commented `[ui]` example and Writerside navigation. The guide covers modes, allowlisting, routes, login/logout, secrets, sessions, CSRF/TLS, reloads, controls, polling, build checks and scope.

24. **Limitations.** One operator identity; fixed TTL/session/rate limits; modern browsers; current-state polling only. Public aggregate counts include private mounts. Credentials require UTF-8. TLS termination and the administrative perimeter remain deployment responsibilities. Unhashed static asset paths use no-store. Asset changes require binary rebuild/restart; config changes do not. Expiry is exercised with a monotonic-time unit test rather than waiting an hour manually. Domain snapshots across mounts/metrics can reflect slightly different moments. No separate build identifier is displayed because existing management exposes package version/capabilities rather than a build hash.

25. **Scope confirmation.** No config editing, secret editing, accounts/RBAC/teams, station/mount provisioning, media/AutoDJ/playlists/scheduling, billing/subscriptions, analytics/history storage, per-mount drain, aliases, capacity validation, optimization or RadioPlatform integration was implemented.

26. **Recommended next milestone.** Review this console with operators in the intended HTTPS/admin-boundary deployment and prioritize concrete usability feedback. Keep the server/console boundary intact. No next feature, optimization, capacity test or integration has been started.

## UIkit design update

The UI now uses UIkit 3.25.26 CSS, vendored with its MIT license and embedded in the binary. The local theme keeps dense tables, responsive navigation, clear focus and native confirmation behavior. No UIkit JavaScript, icons or CDN is loaded. `npm run vendor` refreshes the pinned distribution; the build verifier checks it byte for byte. The additional stylesheet route shares the disabled 404 and enabled MIME/cache/CSP coverage. Original screenshots above predate this styling update.

UIkit update validation: all six Rust UI integration tests and eight frontend tests passed, along with strict Clippy, Rust/Prettier format checks, ESLint and the static build verifier. Browser validation covered login, overview, navigation, scrollable tables, visible confirmation/cancel and a 390px viewport; no console errors or warnings were observed. Updated evidence is in `evidence/operator-ui/uikit/` (overview, confirmation and mobile screenshots). The disposable preview server and credentials were removed.

## Layout refinement

The private console now uses a desktop sidebar, a compact page heading and a grouped overview: source/listener/relay/HLS counts, traffic, delivery and access counters. Uptime is formatted as days/hours/minutes; identifiers and counters retain exact values. Mobile navigation wraps above a two-column metric layout, and detailed tables scroll within the page. All eight frontend tests, formatting, lint and asset verification passed. Browser review verified desktop/mobile widths, navigation and confirmation cancellation with no console warnings or errors. Screenshots are in `evidence/operator-ui/layout/`; the disposable preview and credentials were removed.

Login layout correction: the general `main.uk-container` selector overrode the narrower login selector. The explicit `main.login.uk-container` rule now centers a 420px form and adapts to mobile with 16px side margins. Browser measurements verified both sizes without document overflow; formatting and asset checks passed. Updated screenshot: `evidence/operator-ui/layout/login.png`.

Public status redesign: replaced the field/value dump with server health, three readable metrics and a public stream list, while preserving the sanitized API schema and allowlist. The page distinguishes server acceptance from individual stream availability and explains the scope of aggregate counts. All eight frontend tests, lint, format and build checks passed. Browser review covered desktop and a 390px viewport without page overflow or console errors/warnings; screenshots are in `evidence/operator-ui/public-redesign/`. The disposable preview was stopped.
