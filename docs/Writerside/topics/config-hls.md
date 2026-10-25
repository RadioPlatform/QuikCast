# HLS configuration reference

This page covers HLS configuration and producer responsibilities.

## HLS configuration and producer responsibilities {id="hls-configuration-and-producer-responsibilities"}

`[hls]` enables a separate typed, in-memory audio-object subsystem. It needs no continuous mounts and cannot derive HLS from `/beef` or `/radio.mp3`. It does not watch FFmpeg output directories or accept arbitrary `.m3u8` uploads.

### `username`

Default: **`"hls"`**. Private producer Basic username, using the local 1–64-byte username rules.

### `secret`, `secret_file`

Exactly one required whenever `[hls]` is present. Password length **16–512 bytes**. Must differ from every configured mount secret. These authenticate HLS producer operations, not listener playback or native `/api` access.

### `max_streams`

Default: **16**. Range **1–64**. Maximum registered HLS stream identities.

### `renditions_per_stream`

Default: **8**. Range **1–16**. Maximum renditions for a stream.

### `max_renditions`

Default: **64**. Range **1–128**. Global rendition bound. Per-stream count, global count and allocation reservations all apply independently; the global number need not equal `max_streams × renditions_per_stream`.

### `max_segment_bytes`

Default: **2,097,152 bytes (2 MiB)**. Range **188–16,777,216 bytes**. Maximum individual finite media upload in every supported HLS format. Initialization objects also use this setting, with an additional fixed 256 KiB ceiling. This is a safety ceiling, not an expected segment size or target bitrate. MPEG-TS media must consist of valid whole 188-byte packets under the supported transport/PSI contract; packed and fMP4 objects use their own structural validators, so an arbitrary byte count inside the config range does not make every file size valid.

### `max_segments`

Default: **1,024**. Range **16–4,096**. Per-rendition media/initialization/retired-sequence slot ceiling, shared by current objects and retired sequence bookkeeping. Advertised/staging/grace objects and retired sequence rules can consume slots. It is not the advertised playlist length. The external producer's `window_segments` is a separate rendition-registration input.

### `max_uploads`

Default: **4**. Range **1–16**. Concurrent HLS upload admission bound. It does not change the maximum public segment downloads or continuous listeners. Public HTTP downloads remain subject to shared connection limits and charged retained objects.

### `rendition_budget`

Default: **134,217,728 bytes (128 MiB)**. Per-rendition allocation reservation ceiling. Must not exceed `allocation_budget`, and at startup must cover at least:

```text
8 × (max_segment_bytes + 128) + 4 × 262,144
```

Actual rendition registration performs stricter window/registry reservation checks, so satisfying startup's minimum does not promise acceptance of any arbitrary window size.

For a registered window `W`, `2 × W + 1 + max_uploads` (plus one baseline initialization slot for fMP4) must fit `max_segments`; `W` must also be at most `max_segments / 2`. Its minimum reservation additionally covers those maximum-sized objects, four playlist buffers and rendition segment/retired-index bookkeeping. Object promises are not broken to admit extra work; admission can return 503 instead.

### `allocation_budget`

Default: **536,870,912 bytes (512 MiB)**. Global HLS allocation ceiling, at most **4,294,967,296 bytes (4 GiB)**, and at least `rendition_budget`. It is independent of continuous retained-audio and relay-worker budgets. Actual registry/rendition/object allocations must fit it; count maxima are not simultaneous guaranteed capacities.

### `cors_origin`

Default: **omitted**, disabling HLS CORS headers/preflight support. Optional string of at most **256 bytes**, either `"*"` or one exact HTTP/HTTPS origin such as `"https://player.example.com"` or `"http://localhost:5173"`.

No path, trailing slash, query, fragment, userinfo, whitespace, comma-separated origin list, or wildcard subdomain expression. `"https://player.example.com/"` rejects; use `"https://player.example.com"`. This applies to public HLS responses, not to continuous audio, source credentials or management authorization. With CORS disabled, HLS OPTIONS returns 405; ordinary GET/HEAD delivery still works. Enabled preflight permits Range, If-None-Match and If-Range; responses expose ETag, Accept-Ranges and Content-Range.

### External producer inputs are not TOML settings

The producer registers stream/rendition identities on the private binding under `/internal/v1/hls/streams/STREAM`. Rendition JSON supplies:

```json
{"target_duration":4,"window_segments":6,"bandwidth":256000,"codecs":"mp4a.40.2"}
```

`target_duration` is fixed for a rendition generation, **1–60 seconds**. `window_segments` is **3–256**, subject to the extra configured slot/budget checks. `bandwidth` is a positive `u32` declaration, and `codecs` is bounded to **128** ASCII letters/digits plus `. , -`. Quikcast does not infer peak bitrate or decode samples; supported packed/fMP4 codec properties are validated from framing/initialization, and the producer owns truthful declarations, durations and continuity.

Segment upload uses both `X-HLS-Generation` and `X-HLS-Rendition-Generation`, the declared format's MIME (`video/mp2t` for legacy TS), `X-HLS-Duration-Ms`, and optional `X-HLS-Discontinuity: 0|1`. Publication JSON references consecutive uploaded sequences and includes the expected playlist revision. Master publication references ready renditions and has its own revision. There is no TOML `stream_name`, `hls_time`, `playlist_path`, `target_duration`, segment directory or FFmpeg command field.

MPEG-TS uploads retain packet/initial PAT/PMT structure validation. Rendition JSON additionally accepts `format`: `mpeg-ts` (default), `packed-aac`, `packed-mp3`, or `fmp4`. Packed media requires producer-supplied ID3 HLS timestamps. fMP4 AAC/FLAC requires a compatible immutable initialization uploaded through `.../initializations/ID`, `X-HLS-Initialization: ID` on each fragment, and numeric `initialization` in publication JSON. No encoding/remuxing occurs. See [the detailed audio object guide](hls-audio-containers.md) for registration examples, parser limits, MIME/extensions, compatible initialization replacement, retention and actual client validation.

Public URL shapes are `/hls/STREAM/master.m3u8`, `/hls/STREAM/RENDITION/index.m3u8`, and generation-qualified `.ts`, `.aac`, `.mp3`, `.m4s` media and `.mp4` initialization URLs generated in the playlist. GET/HEAD and ETags are supported. Single GET byte ranges return **206**, invalid/unsatisfiable or multipart ranges **416**; HEAD and playlists ignore Range. Matching If-None-Match returns **304** before range evaluation. Playlists use `no-cache`, generation-qualified media/init uses `public, max-age=31536000, immutable`. See [HTTP serving semantics](hls-http-semantics.md) for syntax, CORS, retention and client evidence. Required player compatibility must be checked on its actual request behavior.

Uploaded unpublished staging expires after **30 seconds**. Advertised objects cannot expire while advertised. Removed objects stay readable for their own duration plus the longest playlist duration that advertised them. A pruned live window must cover at least three target durations. ENDLIST does not itself delete the final advertised objects; deletion hides playlists and retains promised grace objects. All HLS state is process-local and volatile across restart.

HLS upload inactivity is **10 seconds**, with a **30-second total upload/admission deadline**. These are fixed HLS rules, not `[limits].source_timeout_ms`. JSON/playlist descriptions are capped at **262,144 bytes**. See [the HLS publishing guide](hls-audio-containers.md) for complete upload/publication/end/delete operations.

