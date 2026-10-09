# Signed expiring listener URLs

Quikcast verifies temporary capability URLs issued by an external application. The application decides identity and entitlements; Quikcast has no signing endpoint, accounts, sessions, callbacks, or token database. Public playback remains the default.

## Configuration

```toml
[[mounts]]
path = "/private-radio"
secret_file = "source-key" # independent source credential
[mounts.listener_auth]
type = "signed_url"
secret_file = "listener-key"
max_ttl_seconds = 86400
clock_skew_seconds = 0

[hls]
secret_file = "hls-producer-key" # independent producer credential
[hls.listener_auth."/hls/private"]
type = "signed_url"
secret_file = "listener-key"
max_ttl_seconds = 86400
clock_skew_seconds = 0
```

Omit `listener_auth`, or set `type = "none"`, to leave a continuous mount public. HLS streams without an entry are public. Use at most 64 HLS entries. Each HLS entry identifies exactly `/hls/STREAM`, with a 1–64 character alphanumeric, underscore, or hyphen stream identifier. It protects the master playlist and **all renditions, initialization objects, and media objects in that stream**. A capability for one stream cannot authorize another stream. A rendition is a playback variant of the same public stream; this version does not offer separate entitlement policies for variants within one stream. This scope lets ordinary clients switch variants from a signed master playlist.

`max_ttl_seconds` defaults to 86400 (one day), with allowed range 1–604800 (one week). `clock_skew_seconds` defaults to zero, with allowed range 0–60. Skew extends the expired side only; it does not increase maximum future TTL.

Secret paths resolve relative to the configuration file. Quikcast reads raw file bytes before serving, removing exactly one trailing LF or CRLF, matching existing source-secret behavior. All other bytes, including spaces, are significant. The resulting key must be 32–4096 bytes. Missing, unreadable, empty, weak-length, or oversized keys reject startup or the entire reload. Neither secret contents nor paths appear in management responses. Prefer separate strong random keys for each security boundary. One way to create a key is `openssl rand -hex 32 > listener-key`; in that example the key is the ASCII hex text, not hex-decoded bytes.

## Exact signing specification

Use HMAC-SHA-256 with the secret bytes described above. Encode the complete 32-byte MAC as base64url **without padding** (43 characters). The payload is ASCII:

```text
canonical_identity + "\n" + expires_decimal
```

There is exactly one LF separator and **no trailing newline**. Continuous identity is the canonical requested mount (for example `/private-radio`). HLS identity is the configured public stream scope (for example `/hls/private`), regardless of whether the request fetches a master, rendition playlist, init, or segment.

Use query parameters named exactly `expires` and `sig`. Expiry is an unsigned Unix UTC timestamp in canonical decimal: no sign, whitespace, leading zeroes, percent-encoded spelling, or alternate representation. Only unescaped fixed names and canonical values are accepted. Duplicate auth parameters, malformed values, invalid MACs, expired capabilities, or excessive TTLs receive the same small **403 Forbidden** response. Unknown unrelated query parameters are ignored, and are not signed or propagated. The server uses RustCrypto `hmac`/`sha2` and the MAC library's constant-time `verify_slice` primitive ([library documentation](https://docs.rs/hmac/0.12.1/hmac/)).

For host epoch time `now`, authorization requires:

```text
expires >= max(0, now - clock_skew_seconds)
max(0, expires - now) <= max_ttl_seconds
```

The bounds are checked safely before MAC verification. At zero skew, a request at the exact expiry second remains valid. Host UTC time must be correct; operators maintain the system clock.

## Independent test vector

```text
secret bytes (ASCII): 0123456789abcdef0123456789abcdef
identity: /private-radio
expires: 1791504000
payload bytes: /private-radio\n1791504000
signature: VFu-3J9JLyvyAbZwMz_upmhVy0BouocqUWFd4ADtedY
URL: /private-radio?expires=1791504000&sig=VFu-3J9JLyvyAbZwMz_upmhVy0BouocqUWFd4ADtedY
```

This fixed historical timestamp is for interoperability testing, not current playback. The test key is deliberately public and must not be deployed.

## External signer example (PHP)

```php
<?php
$key = file_get_contents('/run/secrets/listener-key');
if ($key === false) { throw new RuntimeException('Cannot read key'); }
if (str_ends_with($key, "\n")) {
    $key = substr($key, 0, -1);
    if (str_ends_with($key, "\r")) { $key = substr($key, 0, -1); }
}
if (strlen($key) < 32 || strlen($key) > 4096) {
    throw new RuntimeException('Invalid key length');
}
// Use the configured canonical identity, never arbitrary user-supplied URL text.
$identity = '/private-radio'; // HLS: '/hls/private'
$expires = time() + 3600; // must be within the server's configured maximum TTL
$mac = hash_hmac('sha256', $identity . "\n" . (string)$expires, $key, true);
$sig = rtrim(strtr(base64_encode($mac), '+/', '-_'), '=');
$path = '/private-radio'; // HLS: '/hls/private/master.m3u8'
$url = $path . '?expires=' . $expires . '&sig=' . $sig;
```

Canonical routing accepts ASCII alphanumerics and `/._-~`, decodes percent-encoded unreserved characters, and rejects duplicate/trailing slashes, dot segments, encoded slashes, non-ASCII bytes, and reserved/ambiguous forms. Sign the decoded configured mount identity; `/priv%61te-radio` routes to `/private-radio` and uses that canonical signature. HLS names use the narrower identifier syntax above.

## Admission, fallback, and expiry

Continuous GET and HEAD both require authorization before fallback, metadata lookup, listener permits, cursors, or records. HEAD creates no listener. Global and requested-mount IP/UA/Geo ACLs also have to allow the request. A signed URL never overrides an ACL, source credential, management token, or relay upstream credential. Existing global drain and final listener commit rules remain unchanged. Each request retains one immutable policy snapshot, so concurrent reload cannot mix key, TTL, and ACL generations.

The requested mount owns fallback admission: private requested → public fallback requires the requested mount's signature; public requested → private serving fallback remains public according to the requested mount's policy. Serving mounts continue to own media capacity. Existing continuous listeners are not disconnected when their URL expires or the signing key rotates. New requests must validate again.

HLS validates **every GET and HEAD**, before object lookup, Range, ETag, 206, 304, or 416 processing. Protected master playlists append the verified query to rendition references; protected rendition playlists append it to media references and `EXT-X-MAP` init URIs. Only verified auth fields are copied. Shared stored playlists remain unchanged. Token-bearing playlist response buffers are bounded and charged to the existing HLS allocation budget. Their ETags identify the rewritten bytes; media-object ETags remain stable. Authorized conditional and Range requests retain normal semantics. Protected responses use `private, no-store` to keep temporary credentials and objects out of shared caches. Public response/cache behavior is unchanged. CORS OPTIONS remains an unauthenticated preflight and reveals no media. New child-object requests fail after expiry; there is no HLS session grace. Choose HLS TTL to cover the intended playback window.

## Rotation, visibility, and deployment

SIGHUP rereads all listener keys even when filenames are unchanged. A successful atomic reload changes authorization for new requests; old URLs then fail. A failed reload preserves all old configuration and keys. Requests already processing use their coherent original snapshot. No key IDs, previous-key overlap, or rotation grace exists in this version. Existing continuous connections keep flowing.

Mount list/detail includes `listener_auth` with `type`, maximum TTL, and skew. `/api/server` includes sanitized `hls_listener_auth` scopes and `listener-signed-url-auth` / `hls-signed-url-auth` capabilities. Metrics expose fixed `listener_signed_auth_denied_total` and `hls_signed_auth_denied_total` counters with no token or mount labels. Application request logs use canonical paths, never full request targets or query strings; auth rejections do not log submitted fields. Keep reverse proxy/CDN/application logs from recording query strings too.

Anyone possessing a valid URL can reuse it until expiry. There is no replay prevention, IP/UA binding, identity tracking, or per-token state. Treat URLs as temporary credentials, use HTTPS through external TLS termination, and avoid logging or sharing them. Short TTLs reduce the sharing window; continuous playback validates once, whereas HLS needs a TTL long enough for repeated requests.

Run `cargo test --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and the real-daemon scenario `python3 tools/proof/signed-url-smoke.py` to validate the feature. The proof output records outcomes without reusable signatures or key material.

## Real daemon evidence

The local October 9, 2026 proof received 4096 byte-exact MP3 bytes before expiry, 4096 after expiry, and 4096 after SIGHUP rotation on the same listener. New requests using expired or replaced capabilities returned 403. Failed key reload retained the active key. The fMP4 AAC proof served a 765-byte init and 24651-byte media object, propagated auth through master/media/MAP references, returned valid 206/304 responses, and rejected unsigned conditional and expired child requests with 403. The trace-level log capture contained neither submitted signatures nor key contents; the daemon exited cleanly. This is local HTTP wire/fixture verification, not a production-player or capacity certification.

Proof outcomes: <resource src="evidence--signed-listener-urls--proof.json"/>. Reproducible daemon scenario: <resource src="tools--proof--signed-url-smoke.py"/>. Stateless verifier: <resource src="src--listener_auth.rs"/>.

Final automated validation: **203 passing tests** (121 library tests, 8 HLS audio integration tests, 24 relay integration tests, 6 reload integration tests, and 44 continuous-stream integration tests), including nine added tests. `cargo test --locked`, strict all-target Clippy, `cargo fmt --check`, and `git diff --check` passed. Next recommended work is playback-client interoperability validation against external signers; no additional feature, profiling, per-mount drain, or control-plane integration was started.
