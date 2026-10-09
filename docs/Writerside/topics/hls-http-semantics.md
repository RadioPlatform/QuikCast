# HLS Range, conditional requests and caching

Public HLS playback now supports single byte ranges for every immutable object: `.ts`, `.aac`, `.mp3`, `.mp4` initialization and `.m4s` fragment. One generic byte-serving path selects the stored object, evaluates `If-None-Match`, and slices its immutable `Bytes`. It preserves canonical MIME and never parses or transforms media during serving. Uploads, continuous mounts, relays and management are unchanged.

## Validators and conditional requests

The pre-existing validators were strong quoted tags: media `"RENDITION_GENERATION-SEQUENCE"`, initialization `"RENDITION_GENERATION-init-ID"`, rendition playlist `"RENDITION_GENERATION-REVISION"`, master playlist `"STREAM_GENERATION-REVISION"`. They applied to both GET and HEAD. Previously only a single exact `If-None-Match` value matched, and Range rejection occurred first. Existing 304 responses had ETag, Content-Type, Cache-Control and configured CORS with no body or Content-Length.

Those validators are retained. Accepted object identities cannot be overwritten or reused after retirement in a generation. Registration allocates monotonically increasing generations from an entropy-seeded process counter; deletion/re-registration creates a new generation. Equality identifies exact immutable bytes without computing hashes during GET or changing ingest. State is volatile on restart; old objects disappear. Cross-restart retention of object validators is therefore unnecessary. Restart generations use fresh OS entropy rather than resetting to a fixed counter. SIGHUP keeps existing generations and snapshot validators.

Playlist revisions identify exactly serialized, atomically published bytes. Repeated GET/HEAD has the same validator until a publication. Any successful publication increments revision, including an identical master publication: identical content can consequently acquire a new validator. This preserves the existing correct generation/revision scheme, though identical republishing can cause an extra 200 revalidation.

`If-None-Match` accepts quoted validator lists, repeated fields, weak validators using weak comparison, and standalone `*` when lookup succeeds. Commas inside quoted opaque tags are not list separators. Malformed conditional values are ignored as a whole; malformed HTTP framing still follows the existing request parser's rejection rules. A matching condition returns **304 before Range**, with ETag, cache policy and configured CORS, no body, no Content-Range and no Content-Length. Missing/retired objects retain normal 404 behavior; wildcard does not create an object.

```http
GET /hls/radio/audio/index.m3u8
If-None-Match: "playlist-tag"

HTTP/1.1 304 Not Modified
ETag: "playlist-tag"
Cache-Control: no-cache
```

## Byte ranges

GET accepts `bytes=100-199` (inclusive), `bytes=500-` (to EOF), and `bytes=-200` (last 200 bytes). Ends beyond EOF are clamped; oversized suffixes select the whole object with 206. Offsets are exact, with no TS packet, audio frame or MP4 box alignment. Full and partial responses advertise `Accept-Ranges: bytes` and carry the same strong ETag and cache policy.

```http
GET /hls/radio/audio/GENERATION-100.m4s
Range: bytes=0-999

HTTP/1.1 206 Partial Content
Content-Type: audio/mp4
Accept-Ranges: bytes
Content-Range: bytes 0-999/123456
Content-Length: 1000
ETag: "GENERATION-100"
Cache-Control: public, max-age=31536000, immutable
```

Unsatisfiable, reversed, malformed, overflowing, zero-suffix, comma-separated multiple ranges and duplicate Range fields return **416**, `Content-Range: bytes */FULL_SIZE`, zero Content-Length, and no media body. The response retains validator, cache policy and configured CORS. Unknown range units are ignored (full 200); range unit names are case insensitive. HTTP OWS is accepted around the range set; spaces inside numbers or around the hyphen are invalid. Numeric parsing uses checked native object-length integers and allocates nothing based on requested offsets. Ingest already rejects empty media/init; defensive handling rejects ranges over empty objects without underflow.

Range on playlists is ignored, yielding normal 200 or conditional 304, with no Accept-Ranges advertisement. **HEAD ignores Range**, returning full Content-Length/metadata or conditional 304 and no body. This is the standards exception allowed by the milestone: [RFC 9110 section 14.2](https://www.rfc-editor.org/rfc/rfc9110.html#section-14.2) defines range processing only for GET and requires other methods to ignore it. HEAD does not return 206/416 for a Range field.

`If-Range` is unsupported. When it accompanies Range, the server conservatively ignores Range and returns full 200 (or prior conditional 304). Multipart responses, Last-Modified/If-Modified-Since, resumable/Content-Range producer uploads, LL-HLS and EXT-X-BYTERANGE playlist generation are not added.

## Caching, access and retention

Playlists use **`Cache-Control: no-cache`**: storage is allowed, but reuse requires revalidation. Immutable media/init uses **`Cache-Control: public, max-age=31536000, immutable`**. Generation-qualified names, atomic immutable commits, retired IDs/floors and new generations on re-registration prevent a public URL from being reused for different bytes. This policy applies equally to 200, 206 and 304; 416 retains it as representation metadata, without media bytes.

Retention removes server lookup entries, not copies held by caches. Previously cached responses can remain available after origin retirement, deletion or a listener ACL change. There is no cache revocation. Public HLS has listener IP/country/UA ACLs rather than playback credentials; producer credentials remain private and unrelated. Operators requiring each playback to check the current ACL should disable caching in their deployment proxy and plan stricter origin cache policy separately.

ACL evaluation precedes object lookup and conditional/range processing. Denied GET/HEAD remains denied with Range or `If-None-Match: *`. OPTIONS keeps the existing preflight behavior and permits the Range and If-None-Match request headers. Configured CORS is preserved on 200/206/304/416 and exposes **ETag, Accept-Ranges, Content-Range** without widening the allowed origin or enabling credentials. No Vary: Range is added. The current server uses Hyper finite byte-backed bodies and has no compression middleware; known full/slice lengths are explicit and media has no dynamic Content-Encoding.

Lookup clones the immutable byte reference and releases index locks before response construction. `Bytes::slice` retains charged backing without copying the full object. A captured 200/206 can finish after retention removes its lookup entry; later requests get 404. Existing response-held fMP4 media backing also retains its initialization dependency. No separate range cache, streaming lock, new metrics or INFO-per-range logging is introduced.

## Validation

Run `cargo test --locked --all-targets`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --check` and `git diff --check`. Integration coverage includes all media modes and both fMP4 initialization variants, closed/open/suffix ranges, exact slices, header metadata, invalid/duplicate fields, weak/list/wildcard revalidation, conditional precedence, playlist revision changes, identical master republication, ACL denial, SIGHUP and retention-held 200/206 bodies. Parser property tests cover arbitrary bounded header input and slice bounds.

Build the daemon, then run:

```sh
python3 tools/proof/hls_audio_smoke.py --http-semantics --output evidence/hls-http-semantics
```

This records actual curl HEAD/closed/suffix/304/416 headers and response bytes for every uploaded object and decodes five served HLS audio modes with FFmpeg's default HTTP range probing. FFmpeg sometimes requires `-allowed_extensions ALL`; that is recorded per mode. Curl evidence does not establish browser compatibility. VLC and browser qualification are recorded separately in the completion review.

Equivalent operator commands (substitute a real retained object and its returned tag):

```sh
curl -I http://127.0.0.1:8000/hls/radio/audio/GENERATION-100.m4s
curl -H 'Range: bytes=0-99' http://127.0.0.1:8000/hls/radio/audio/GENERATION-100.m4s
curl -H 'Range: bytes=-100' http://127.0.0.1:8000/hls/radio/audio/GENERATION-100.m4s
curl -H 'If-None-Match: "GENERATION-100"' http://127.0.0.1:8000/hls/radio/audio/GENERATION-100.m4s
```

## Signed listener URL authentication

See [signed expiring listener URLs](signed-listener-urls.md) for mount-local and HLS stream configuration, exact signing rules, external PHP signing, atomic key rotation, sanitized management fields, and protected cache/Range semantics.
