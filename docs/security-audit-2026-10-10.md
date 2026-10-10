# Quikcast security audit — 2026-10-10

The initial audit reviewed the working tree at base commit `7e7685f`, including the existing uncommitted UI changes. This is a source review with isolated loopback reproductions and dependency scans, not a production penetration test. The original findings and evidence below describe the state before remediation.

## Remediation completed — 2026-10-10

All three application findings have been addressed, and both dependency advisory matches have been removed:

- Administrative admission now has independent fixed reserves of 32 connections and 16 handshakes, with administrative accepts prioritized. Public caps retain their configured values; total inbound admission is bounded by those caps plus the reserves.
- Login attempts are limited to five per second per validated client IP. Tracking is bounded to 256 clients, with expired-window cleanup and oldest-window eviction. A separate 32-permit ceiling bounds concurrent login bodies without imposing the old global attempt quota. IPv4-mapped addresses share their IPv4 bucket; untrusted forwarded headers cannot change identity.
- Private UI passwords require at least 15 Unicode characters excluding whitespace padding, at most 512 UTF-8 bytes, and rejection of whitespace-only, repeated-character and selected obvious common passwords. Existing weak passwords must be replaced before restart; a failed credential reload retains the active configuration and sessions.
- Hickory resolver/proto/net now use 0.26.3. DNS runtime/driver ownership was migrated to the new API, preserving bounded cancellation and task cleanup. The HTTPS regression now resolves `localhost`, in addition to verifying certificate rejection and authenticated success. The final RustSec scan reports zero vulnerability matches and no warnings; see `security-audit-2026-10-10-rustsec-after.json`.

**Verification:** the full locked Rust suite passed 265 tests (157 library tests and 108 integration tests); the final UI unit checks also passed after tightening whitespace handling. All 14 JavaScript UI checks passed. Clippy passed for all targets with warnings denied, and the diff passed whitespace checks.

New network regressions verify administrative health and authenticated management while public handshakes/connections are saturated; login isolation across trusted client IPs and rejection of spoofed identities; and rejection/recovery at the concurrent login-body ceiling. Password tests cover weak values, whitespace padding, Unicode character counts and the byte ceiling.

**Remaining operational constraints:** clients sharing a NAT share their login quota; a distributed attacker can churn the bounded tracking table. Strong credentials and appropriate administrative proxy access remain necessary. These changes are in the local working tree and have not been deployed. Documentation and the example configuration describe the updated limits and credential requirements.

## Findings

### Medium — public clients can starve the administrative listener

**Location:** `src/server.rs:196–197`, `src/server.rs:210–215`, `src/server.rs:293–299`.

Both listeners share the same connection and handshake semaphores. An unauthenticated public client can occupy the handshake permits with incomplete request headers; administrative connections then fail admission and are dropped before authentication or routing. Filling the shared connection capacity has the same cross-listener effect. This blocks health checks, management actions and private HLS producer operations, even though the administration listener binds loopback.

**Reproduced:** with `max_handshakes=4` and a five-second header deadline, four public TCP clients sent an incomplete HTTP header. `/health/live` on the separate admin socket changed from HTTP 200 to `ConnectionResetError`, then returned HTTP 200 once those clients closed. The default 128-permit handshake cap raises the connection count required; deadlines limit each connection's duration, but repeated connections can sustain pressure. Exposure depends on public-listener reachability and upstream limits.

**Fix:** reserve administrative connection and handshake capacity, or give the listeners independent bounded quotas. Add a regression check that authenticated control and health requests remain admitted while public admission is saturated. Keep the overall resource budget bounded.

### Medium — global login quota enables operator login denial of service

**Location:** `src/ui.rs:355–364`.

The private UI tracks five login attempts per second in one shared counter. Every qualifying request increments it before credentials are checked. A client that can reach `/ui/login` can consume the quota for all operators; the custom browser header is freely sendable by a direct HTTP client. Existing sessions remain usable, but new logins are denied. The documentation explicitly describes this global policy; this finding concerns its availability consequence.

**Reproduced:** five wrong-password submissions returned HTTP 401. An immediately following correct-password submission returned HTTP 429. The correct credentials succeeded with HTTP 204 after the window reset. Sustained denial by continuously consuming subsequent windows is inferred from this shared-state behavior.

**Fix:** use bounded per-client attempt limits based on the validated transport/proxy identity, plus a separate global ceiling for resource protection. Avoid arbitrary unbounded IP maps. Consider restricting operator endpoints at the proxy boundary.

### Low — private operator UI accepts trivially weak passwords

**Location:** `src/ui.rs:74–78`.

Private UI configuration accepts any nonempty UTF-8 password up to 512 bytes, including one character. Since the credential authorizes source/listener disconnects, relay controls and server draining, a weak configured password can expose substantial operator privileges. This is a configuration-hardening gap, not authentication bypass with a strong password. SHA-256 here is an in-memory comparison representation; the file already stores the plaintext secret, so this audit does not classify it as a password-database hashing vulnerability.

**Reproduced:** a password file containing `x` passed startup validation and a login using `x` returned HTTP 204.

**Fix:** enforce a suitable minimum human-password length, reject obvious weak passwords, and document generated credentials. Retain constant-time comparison, the upper byte ceiling and protected secret-file permissions.

## Dependency results and reachability

`npm audit --json --ignore-scripts`: **zero known advisories** across the locked UI dependency graph (144 total dependencies in npm's report).

`cargo-audit 0.22.2`: **two advisory matches** in `hickory-proto 0.25.2`, pulled through `hickory-resolver 0.25.2`. The RustSec database contained 1,296 advisories at commit `7eebec69c352c7191b1f13eb95dd510eeca5d1de`, last updated 2026-10-09. These matches are not counted as two proven application exploits:

- [RUSTSEC-2026-0118](https://rustsec.org/advisories/RUSTSEC-2026-0118.html): DNSSEC NSEC3 validation can loop and exhaust memory. `cargo tree --locked -e features -i hickory-proto` confirms that neither DNSSEC backend is enabled here, excluding the advisory's stated prerequisite in the current feature graph.
- [RUSTSEC-2026-0119](https://rustsec.org/advisories/RUSTSEC-2026-0119.html): quadratic DNS name compression during encoding. The current application performs outbound lookups for operator-configured relay hosts; a path that encodes an attacker-controlled large record set was not established. Treat application reachability as unconfirmed. The advisory identifies `hickory-proto >=0.26.1` as fixed.

**Recommended maintenance:** migrate the Hickory resolver dependency to a compatible release that incorporates the fixes, then rerun relay DNS, timeout, cancellation and HTTPS checks. This likely requires a resolver API migration rather than a lockfile-only update because the manifest pins the 0.25 release series.

## Controls examined

Confirmed bounded request headers, unique security-sensitive headers, rejection of conflicting HTTP body framing, restrictive canonical paths, constant-time Basic/Bearer checks, scoped HMAC listener capabilities, source/listener ACL evaluation, bounded media/upload retention, verified outbound TLS, session entropy and expiry, HttpOnly/Secure/SameSite cookies, CSRF tokens and non-simple browser headers, UI CSP and text-based rendering, atomic credential reload, and management redaction.

Fallback authorization intentionally belongs to the requested mount: a public requested mount may serve a private fallback. This is explicitly documented in `signed-listener-urls.md`, so it is not reported as an accidental bypass. Operators must avoid public aliases to content they intend to keep private. UI status is also intentionally public in both modes, with a configured mount allowlist.

## Validation and limits

- Locked Rust build succeeded.
- All 155 library tests passed across the initial run and the socket-enabled rerun: the first run passed 152 and encountered three sandbox socket failures; the rerun passed 154, including those three, while filtering the bundled-database check that had already passed.
- All six UI integration tests passed, covering authentication, CSRF, logout, source/listener controls, relay revision checks, credential rotation and response redaction.
- All 14 JavaScript UI checks passed, including unsafe HTML sink checks and authentication-expiry handling.
- Isolated probes used disposable credentials, an offline mount, reduced capacity limits and loopback bindings. Production services were not targeted.
- Existing unit/property tests cover hostile media and parser inputs; no new sustained fuzzing campaign or full production-scale load test was performed.
- Actual proxy routing, TLS termination, secret permissions, deployed configuration and production exposure were not assessed. No critical or high-severity exploit was established within the reviewed scope.

Prioritize administrative admission isolation, then login availability, password policy and the Hickory update. Reproduction evidence and the disposable probe are saved alongside this report.

An interactive Canvas source is also saved alongside the report. The Canvas skill's managed workspace directory is unavailable in this environment, so managed Canvas rendering was not verified.
