# HLS audio containers and immutable objects

Quikcast accepts pre-produced HLS audio objects through its authenticated typed producer API. It validates bounded framing, commits immutable bytes, serializes revision-checked playlists, and serves the original bytes. The producer owns encoding, muxing, timestamps, segment duration and continuity. Quikcast never repairs, encodes, decodes, remuxes or invokes FFmpeg in production. Continuous sources and relays remain independent of HLS.

## Supported media

A rendition registration supplies a closed `format` plus its `codecs` declaration. Omission of `format` preserves legacy MPEG-TS behavior. MIME and encoded structure must match the declared format; extensions are generated consistency checks, never the authoritative type.

- **MPEG-TS + AAC:** `format: "mpeg-ts"`, usual `codecs: "mp4a.40.2"`, media `.ts`, canonical `video/mp2t`. Existing packet/PAT/PMT validation and producer API behavior remain unchanged. Transport validation does not decode payloads or expand codec support.
- **Packed AAC-LC:** `format: "packed-aac"`, `codecs: "mp4a.40.2"`, media `.aac`, canonical `audio/aac`. Requires complete ADTS frames and producer-supplied HLS timestamp metadata.
- **Packed MPEG Layer III:** `format: "packed-mp3"`, `codecs: "mp4a.40.34"`, media `.mp3`, canonical `audio/mpeg`. `mp3` is accepted as a declaration alias and normalized in master playlists.
- **fMP4 AAC-LC:** `format: "fmp4"`, `codecs: "mp4a.40.2"`, immutable `.mp4` initialization plus `.m4s` media, both canonical `audio/mp4`.
- **fMP4 FLAC:** `format: "fmp4"`, `codecs: "fLaC"`, the same initialization/media object forms and `audio/mp4`. `flac` is accepted as a declaration alias and normalized to `fLaC` in master playlists. Management reports sample rate, channels and bits per sample from STREAMINFO in `dfLa`.

Ogg HLS, native `.flac` HLS, ALAC, AC-3/E-AC-3, video, encryption/DRM, DASH and LL-HLS are not implemented. AAC support in the new formats is AAC-LC; HE-AAC/SBR/PS declarations are rejected. A stored object being structurally accepted does not establish universal player compatibility.

The format/framing rules follow [HLS RFC 8216](https://www.rfc-editor.org/rfc/rfc8216.html), audio MP4 MIME follows [RFC 4337](https://www.rfc-editor.org/info/rfc4337/), and FLAC initialization follows [Xiph's FLAC-in-MP4 mapping](https://github.com/xiph/flac/blob/master/doc/isoflac.txt). Validation covers the implementation subset below, rather than full decoder conformance.

## Object and generation model

Playlist snapshots are mutable logical state published atomically as immutable response bytes. Media segments and initialization objects are separately committed immutable objects with typed kind/format, stored MIME identity, byte length and generation-qualified identity. Public responses retain charge-owned byte references through concurrent retirement.

Each **rendition generation** fixes its container and codec. Packed segments must retain the same sample rate/channels across uploads. fMP4 initialization replacements must retain the exact validated track, timescale, codec configuration and fragment defaults; changed decoder configuration requires a new rendition generation. A stream may contain separately registered renditions. Registering over an existing identity remains a conflict.

Use existing master withdrawal, rendition DELETE and retention cleanup before re-registering a rendition identity. Alternatively register a new rendition/stream identity. Generation guards prevent an old producer from mutating its replacement. A format change does not splice incompatible objects into an existing playlist generation.

## Producer API: registration

The private producer binding uses the existing HLS Basic credential. These routes do not use the native management Bearer token. Configure `[hls]` normally; no per-codec switches or new startup fields are required. See [the configuration guide](configuration.md#hls-configuration-and-producer-responsibilities).

1. `PUT /internal/v1/hls/streams/STREAM` with an empty body creates a stream and returns its string-valued generation.
2. `PUT /internal/v1/hls/streams/STREAM/renditions/RENDITION` with `Content-Type: application/json` and `X-HLS-Generation` creates the rendition:

```json
{
  "format": "fmp4",
  "target_duration": 3,
  "window_segments": 6,
  "bandwidth": 128000,
  "codecs": "fLaC"
}
```

The response contains the string-valued rendition generation and revision 0. Target duration remains 1–60 seconds, window 3–256 within configured limits, bandwidth a positive `u32`, and codec text at most 128 restricted ASCII bytes. New formats accept only the declarations above. Legacy MPEG-TS codec declaration syntax remains unchanged; producers remain responsible for truthful legacy declarations.

Use `X-HLS-Generation` and `X-HLS-Rendition-Generation` on subsequent rendition mutations. Missing/malformed guards reject; stale identities conflict. Numeric object/sequence identifiers are canonical unsigned decimal `u64`: no sign, leading zeroes except `0`, extension, path separator or arbitrary filename.

## Producer API: initialization upload

For fMP4 only:

```text
PUT /internal/v1/hls/streams/STREAM/renditions/RENDITION/initializations/INIT_ID
Authorization: Basic ...
X-HLS-Generation: STREAM_GENERATION
X-HLS-Rendition-Generation: RENDITION_GENERATION
Content-Type: audio/mp4
Content-Length: ...

<producer-generated initialization bytes>
```

Successful validation/commit returns **201** with an empty body. A committed identity cannot be overwritten; duplicate/concurrent uploads have one winner and **409** for the other. Invalid structure returns **400**, unsupported codec/container/MIME **415**, oversize **413**, and exhausted capacity **503**. All validation completes before visibility. Native producer errors retain the existing finite HTTP envelope rather than the `/api` JSON envelope.

Initialization uploads have no duration, sequence accounting or discontinuity flag. `X-HLS-Duration-Ms`, `X-HLS-Initialization` and `X-HLS-Discontinuity` on this route reject. Initialize before uploading dependent fragments. No producer-supplied path is copied into a playlist.

Its public URI is:

```text
/hls/STREAM/RENDITION/RENDITION_GENERATION-init-INIT_ID.mp4
```

## Producer API: media upload

Existing sequence upload paths remain unchanged:

```text
PUT /internal/v1/hls/streams/STREAM/renditions/RENDITION/segments/SEQUENCE
Authorization: Basic ...
X-HLS-Generation: STREAM_GENERATION
X-HLS-Rendition-Generation: RENDITION_GENERATION
X-HLS-Duration-Ms: 2000
X-HLS-Discontinuity: 0
Content-Type: audio/mp4
Content-Length: ...
```

For fMP4, additionally supply `X-HLS-Initialization: INIT_ID`; it must identify a committed, retained compatible initialization. Missing/unavailable initialization rejects before accepting media. Other formats reject this header. TS uses `video/mp2t`, packed AAC `audio/aac`, packed MP3 `audio/mpeg`, and fMP4 `audio/mp4`; MIME parameters retain the existing handling, but new MIME aliases are not introduced.

The route validates the declared container's structure and commits the original finite bytes. It does not sniff and reinterpret a mismatched body. Chunked uploads retain the existing bounded body framing/deadline contract. A duplicate sequence conflicts rather than replacing bytes. Duration must be positive and meet the existing target-duration rounding guard. Producer durations/timestamps must describe actual media; the server does not derive or rewrite the timeline.

## Packed audio validation

Every segment starts with ID3v2.3/v2.4 containing exactly one timestamp `PRIV` frame for `com.apple.streaming.transportStreamTimestamp`, with an eight-byte big-endian value whose upper 31 bits are zero. The producer supplies this metadata; Quikcast preserves it. An ADTS/MP3 file without this timestamp is not accepted as packed HLS.

ID3 staging is at most 64 KiB and 256 frames; sizes must fit the object. This initial subset rejects unsynchronization, extended/footer tag flags and flagged frames. Ordinary bounded unflagged frames and padding are accepted. Subsequent well-formed ID3 tags may occur between audio frames. Encoded media must consist of complete, contiguous valid frame headers/lengths without arbitrary trailing bytes. AAC-LC permits one ADTS raw data block per frame. MP3 validation uses the existing Layer III header/length helper. Neither parser decodes payloads.

## fMP4 validation subset

Initialization requires an ISO-BMFF `ftyp` with supported iso6-or-later/CMAF-compatible brand, followed by `moov`; exactly one audio `trak`, zero movie/track duration, empty sample tables, self-contained data reference, one supported sample entry and matching `mvex/trex` are required. Video/subtitle/multiple tracks, external data references, encrypted sample entries/auxiliary encryption boxes and unsupported codecs reject.

AAC uses `mp4a/esds` and bounded AAC-LC AudioSpecificConfig with indexed sample rate and explicit channel configuration. FLAC uses `fLaC/dfLa` metadata, with first STREAMINFO parsed through the shared FLAC property helper. Native FLAC stream framing is not applied to MP4 media bytes. Codec configuration and sample-entry properties must agree.

A media object contains **one `moof`/`mdat` pair**, one matching `traf/tfhd`, required `tfdt`, and one or more valid `trun` runs. Movie-fragment-relative addressing and sample-description identity must match initialization. Sample sizes/durations must exist and be positive, and sample byte ranges must fill the declared media payload without gaps/overlap/out-of-bounds references. Sample payloads are not decoded, checked against codec syntax or edited. Multiple fragment pairs in one object, alternate sample entries and QuickTime audio sample-entry versions are outside this initial subset.

Bounds are **1,024 inspected boxes**, **8 nesting levels** and **65,536 samples per fragment**. Headers, extended 64-bit sizes, minimum sizes, object bounds and checked arithmetic are validated. Size-zero “through EOF” boxes reject. Unknown optional boxes are skipped within valid bounds; they cannot bypass required track/configuration checks. No parser heap allocation or external decoding library is needed.

## Playlist publication and initialization replacement

The producer submits structured state; Quikcast owns text serialization. Raw `.m3u8` upload is not an ingest endpoint. First upload initialization (if applicable), then media, then publish:

```json
{
  "expected_revision": 0,
  "initialization": 1,
  "segments": [
    { "sequence": 0, "duration_ms": 2000 },
    { "sequence": 1, "duration_ms": 2000 }
  ],
  "end": false
}
```

Send it to `PUT .../renditions/RENDITION/publication`, with both generation guards and `application/json`. `initialization` is a numeric ID and required for fMP4; it is omitted for other formats. Every referenced media object must already exist and use that same initialization. Missing, expired, wrong-init or mixed-init references reject the whole publication without changing the current snapshot or revision.

TS/packed playlists emit version **3**; fMP4 emits **7**, an exact generation-qualified `EXT-X-MAP` URI and `.m4s` references. Masters emit version 7 when referencing fMP4, otherwise 3. Existing EXTINF, media sequence, discontinuity sequence, ENDLIST and revision guards remain. Master publication still references ready rendition names.

A compatible initialization replacement uses a **new immutable ID**. Upload its fragments, then publish a window referencing only that initialization. When replacing the current initialization, the first listed fragment must be marked discontinuous on upload and publication. A live window still obeys the existing progression and three-target-duration rules; old/new initialization objects cannot mix in one published window. Old media/init remains readable through promised retention. Changing the decoder configuration requires a new rendition generation rather than this compatible replacement operation.

## Retention, resource accounting and serving

Initialization and media share the configured `max_segments` object/retired-sequence slot ceiling. Initialization IDs use bounded retired-floor bookkeeping rather than accumulating an unbounded tombstone namespace. IDs at/below the retired floor cannot be uploaded again. Prefer monotonically increasing IDs.

Unreferenced staged initialization/media expires after 30 seconds. Advertised media stays pinned. Removed media retains its duration plus its longest advertised playlist duration; initialization remains retained by the current snapshot, retained media and response-held fragment backing. A held media response keeps its initialization alive even after map retirement. Obsolete initialization is removed after staging grace and its final dependent reference releases. Already-held response bytes remain valid after namespace removal.

Media size remains `[hls].max_segment_bytes`, default **2 MiB**. Initialization size is at most **min(max_segment_bytes, 256 KiB)**. Both use the existing upload semaphore and global/rendition budgets, ten-second inactivity and thirty-second total deadlines. fMP4 registration reserves extra initialization/index metadata; media uploads charge their configured maximum plus 256 bytes overhead, initialization uploads their ceiling plus 512 bytes. Legacy TS/packed media retains its 128-byte upload overhead. Those are conservative admission reservations, not total-process RSS estimates.

A window `W` needs `2W + 1 + max_uploads` slots, plus one baseline initialization slot for fMP4. More staged/replaced initialization consumes remaining bounded slots and budgets; capacity refusal preserves published promises. ENDLIST alone does not remove final advertised objects. DELETE and restart retain existing behavior; all state is volatile across restart.

Public GET serves exact committed bytes; HEAD returns the same Content-Type/length without a body. Names are server-generated as `GENERATION-SEQUENCE.ts|aac|mp3|m4s` or `GENERATION-init-ID.mp4`. Wrong extensions, stale generations and unsafe/noncanonical paths reject. All approved extensions use the same global public listener policy, CORS and connection admission path.

HLS producer IP ACLs remain **absent**. All new uploads require the same existing HLS Basic credential; continuous `source_access` does not authorize/restrict internal HLS uploads. SIGHUP credential/CORS changes affect future requests without discarding objects, generations or publications. Static HLS capacities still require restart.

The subsequent [HLS HTTP semantics milestone](hls-http-semantics.md) extends the existing validators with single GET ranges, conditional lists/weak comparison, 304 precedence, immutable media caching and exposed range headers. HEAD ignores Range according to RFC 9110; playlist Range is also ignored.

## Inspection, capabilities and operational checks

Native Bearer-authenticated `/api/hls/STREAM/renditions/RENDITION` adds `format`, `container`, `codec`, `content_type`, `initialization_object`, `initialization_object_count`, `media_object_count` and `audio_properties`. The current initialization name is null before publication. Properties are null for legacy TS; packed audio supplies rate/channels and fMP4 FLAC also supplies bit depth. Retained bytes now include initialization bytes; allocation reservations include response-held retired bytes. Producer inspection retains its existing generation/revision fields and adds format/initialization/property context.

Capabilities retain `hls-mpeg-ts` and add `hls-mpeg-ts-aac`, `hls-packed-aac`, `hls-packed-mp3`, `hls-fmp4-aac`, `hls-fmp4-flac`. Existing counters remain: segment counters count media, while request/rejection/allocation accounting includes initialization operations. Debug acceptance events carry bounded rendition/container/codec/kind/length fields, never payloads or credentials. No dynamic metric labels were added.

Reproduce fixtures with `python3 tools/proof/hls_audio_fixtures.py`, then build with locked dependencies and run `python3 tools/proof/hls_audio_smoke.py`. FFmpeg is a test/producer dependency, never a daemon dependency. The harness authenticates actual ingest, verifies every GET byte hash and HEAD header, then decodes each served master playlist with nonseekable FFmpeg HTTP options. Producer fixtures avoid FFmpeg's empty FLAC terminal fragment and unprobeable one-frame MP3 tail; Quikcast continues rejecting malformed/empty objects.

Actual validation results and compatibility limits are recorded in `evidence/generalized-hls-audio/report.json`. Whole-object playback uses `-seekable 0 -http_seekable 0 -http_persistent 0`. VLC and native/browser playback have not been qualified by that harness. FLAC-in-fMP4 acceptance must not be advertised as universal HLS player support. Test required clients with their actual codec/container and request behavior.

Implementation and tests: <resource src="src--hls--format.rs"/>, <resource src="src--hls--mp4.rs"/>, <resource src="src--hls--packed.rs"/>, <resource src="src--hls--store.rs"/> and <resource src="tests--hls_audio.rs"/>.
