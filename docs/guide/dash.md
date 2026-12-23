# MPEG-DASH for audio

**MPEG-DASH** (Dynamic Adaptive Streaming over HTTP) is an ISO standard for streaming media as small files described by an XML manifest, the **MPD**. It does the same job as [HLS](/guide/hls), but it is a separate format with its own manifest and its own players. Use it when your player is built on DASH, such as dash.js or Shaka Player.

## DASH or HLS?

| | DASH | HLS |
|---|---|---|
| Manifest | One XML file, `manifest.mpd` | Text playlists, `master.m3u8` plus one per rendition |
| Media Quikcast can serve | Fragmented MP4 (AAC, FLAC) | Fragmented MP4, MPEG-TS, packed AAC and MP3 |
| Typical players | dash.js, Shaka Player | Safari, iPhone apps, hls.js, Shaka Player, VLC |

You do not have to choose. A fragmented MP4 stream is served both ways from the same segments. If you need to reach iPhones, offer HLS.

## How Quikcast serves DASH

There are two ways, matching where your segments come from:

- **Published streams.** Your producer uploads fragmented MP4 segments, and Quikcast **writes the MPD for you**.
- **A directory.** Your muxer writes its own MPD and segments to disk, and Quikcast [serves those files](#serve-dash-from-a-directory) unchanged.

As with HLS, Quikcast never encodes. Something else must produce the segments.

```mermaid
flowchart LR
  P["Your producer<br/>(FFmpeg + script)"] -->|"upload fMP4 segments<br/>private ingest API"| Q["Quikcast<br/>writes the MPD"]
  Q -->|"/hls/radio/manifest.mpd"| B["DASH players"]
```

::: info DASH and HLS share one table
DASH and HLS share the `[adaptive]` table. Both are on by default; set `dash = false` or `hls = false` to serve only one. Streams are published through `/internal/v1/hls/` and played from `/hls/NAME/manifest.mpd`, and the `hls_*` metrics cover both. Access rules and signed links apply to both. Older configurations call this table `[hls]`; it still works.
:::

## 1. Turn it on

```toml
[adaptive]
username = "hls"
secret_file = "secrets/hls-ingest"
cors_origin = "https://player.example.com"
```

The ingest password must be different from every mount password. `cors_origin` lets a web player on that exact origin load your stream. See [`[adaptive]` in the reference](/reference/configuration#adaptive) for capacity settings.

## 2. Publish a stream

This script makes three 2-second AAC segments, publishes them and leaves you a manifest you can play. Run it from the folder that holds `secrets/`, on the same machine as Quikcast.

```sh
HLS=http://127.0.0.1:9090/internal/v1/hls/streams
PW=$(cat secrets/hls-ingest)
c() { curl -sS --fail-with-body -u "hls:$PW" "$@"; }     # authenticated curl
gen() { sed -E 's/.*"generation":"([0-9]+)".*/\1/'; }     # pull the generation out of a reply

# Make an initialization segment (init.mp4) and three media segments (seg0.m4s ...)
ffmpeg -loglevel error -y -f lavfi -i "sine=frequency=440:duration=6" -c:a aac -b:a 128k \
  -f hls -hls_time 2 -hls_segment_type fmp4 -hls_fmp4_init_filename init.mp4 \
  -hls_segment_filename 'seg%d.m4s' -hls_list_size 0 segments.m3u8

# 1. Create the stream, then a fragmented MP4 rendition.
SG=$(c -X PUT $HLS/radio | gen)
RG=$(c -X PUT $HLS/radio/renditions/aac \
  -H 'Content-Type: application/json' -H "X-HLS-Generation: $SG" \
  -d '{"format":"fmp4","target_duration":2,"window_segments":6,"bandwidth":128000,"codecs":"mp4a.40.2"}' | gen)
R=$HLS/radio/renditions/aac
G=(-H "X-HLS-Generation: $SG" -H "X-HLS-Rendition-Generation: $RG")

# 2. Upload the initialization segment, then the media segments.
c -X PUT $R/initializations/1 "${G[@]}" -H "Content-Type: audio/mp4" --data-binary @init.mp4
for n in 0 1 2; do
  c -X PUT $R/segments/$n "${G[@]}" -H "X-HLS-Initialization: 1" -H "X-HLS-Duration-Ms: 2000" \
    -H "Content-Type: audio/mp4" --data-binary @seg$n.m4s
done

# 3. Publish the window, then the master playlist. The manifest needs both.
c -X PUT $R/publication "${G[@]}" -H 'Content-Type: application/json' \
  -d '{"initialization":1,"expected_revision":0,"segments":[{"sequence":0,"duration_ms":2000},{"sequence":1,"duration_ms":2000},{"sequence":2,"duration_ms":2000}],"end":true}'
c -X PUT $HLS/radio/master -H 'Content-Type: application/json' -H "X-HLS-Generation: $SG" \
  -d '{"expected_revision":0,"renditions":["aac"]}'
```

The script ends the rendition (`"end": true`) so you can play it whenever you like. A live producer sends `"end": false` and keeps uploading new segments and publishing a sliding window. Every call is described in the [HLS ingest API reference](/reference/hls-ingest-api).

::: tip Running it again
A stream name stays in use until it is deleted or Quikcast restarts, so a second run gets `409`. Restart Quikcast or change `radio` to a new name.
:::

## 3. Play it

```text
http://your-server:8000/hls/radio/manifest.mpd
```

With [Shaka Player](https://github.com/shaka-project/shaka-player):

```js
const player = new shaka.Player();
await player.attach(document.querySelector('audio'));
await player.load('https://radio.example.com/hls/radio/manifest.mpd');
```

With [dash.js](https://github.com/Dash-Industry-Forum/dash.js):

```js
const player = dashjs.MediaPlayer().create();
player.initialize(document.querySelector('audio'), 'https://radio.example.com/hls/radio/manifest.mpd', true);
```

A web page on another origin needs that origin in `cors_origin`.

## What is in the manifest

- **Only fragmented MP4 renditions.** MPEG-TS and packed renditions are HLS-only. A stream without an fMP4 rendition returns `404` for the manifest.
- **A segment timeline.** Segment start times are read from the media itself, so your producer's timestamps must increase from each segment to the next.
- **Live or finished.** While the stream is live the manifest is `dynamic` and slides with the window. Once every included rendition has ended it is `static`.
- **Discontinuities.** Only the segments after the latest discontinuity are listed, because one DASH period cannot describe a change of initialization segment.
- **Mixed codecs.** AAC and FLAC renditions are listed as separate adaptation sets, so players do not switch between them.
- **No time server.** The manifest does not name a clock (`UTCTiming`), so a player may use its own default. dash.js asks `time.akamai.com`.

## Serve DASH from a directory

If your muxer already writes DASH to disk, point Quikcast at the folder above it. No producer password is needed.

```toml
[adaptive]
directory = "/var/lib/radio/streams"
cors_origin = "https://player.example.com"
```

Each subdirectory is one stream. Create it first, then run your muxer. This FFmpeg command writes a live stream:

```sh
mkdir -p /var/lib/radio/streams/radio
ffmpeg -re -i input.mp3 -c:a aac -b:a 128k -f dash -seg_duration 2 -window_size 6 \
  -use_template 1 -use_timeline 1 /var/lib/radio/streams/radio/manifest.mpd
```

It plays at `/hls/radio/manifest.mpd`. Quikcast serves the MPD exactly as your muxer wrote it, as `application/dash+xml`, along with its `.m4s` and `.mp4` files. The path, file and caching rules are the same as for [HLS from a directory](/guide/hls#serve-hls-from-a-directory), and listeners are [counted the same way](/guide/hls#counting-listeners).

## Protect a stream

[Signed links](/guide/signed-urls#hls-streams) work on published and directory streams. Request `manifest.mpd` with the signed query, and Quikcast adds it to every segment address in the manifest. The file on disk is not changed.

A directory manifest must say where its segments are with `SegmentTemplate` or `SegmentList`, using addresses on the same server. FFmpeg's `-use_template 1`, shown above, does this. When a stream uses signed links, a manifest answers `404` if it has any of these:

- a `Representation` with neither `SegmentTemplate` nor `SegmentList`, such as single-file output
- a segment address with a host name, such as `https://cdn.example/…`
- a `BaseURL` that is not a relative folder ending in `/`
- byte ranges without their own file address, `Location`, `PatchLocation` or `xlink` references
- a document type declaration, or more than 1 MiB of signed output

To see why a manifest was refused, set [`log_filter = "quikcast=debug"`](/reference/configuration#log-filter) and restart Quikcast.

## Not supported

Video, encryption (DRM), low-latency DASH, multiple periods in generated manifests, and relaying a DASH source into a mount.
