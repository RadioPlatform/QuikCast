# Keep listeners connected (silence)

When an encoder drops, listeners normally lose their stream: Quikcast closes their connections and every player has to reconnect. With **silence**, a mount that has no source plays quiet audio instead, so listeners stay connected, and they move to the live stream by themselves as soon as an encoder returns. It works like the fallback file in Icecast and AzuraCast. By default Quikcast plays silence; you can also give it [an audio file to loop](#play-a-file-instead), such as a "we'll be right back" message.

```mermaid
flowchart LR
  E["Encoder drops<br/>or times out"] --> S["Listeners hear silence<br/>and stay connected"]
  S --> R["Encoder reconnects"]
  R --> L["Listeners move to the live stream<br/>without reconnecting"]
```

## Turn it on

For every mount:

```toml
[silence]
enabled = true
```

For one mount only:

```toml
[[mounts]]
path = "/live.mp3"
secret_file = "secrets/live-source"
silence = true
```

A mount's own `silence = true` or `silence = false` always wins over `[silence] enabled`. Both apply on reload.

## What listeners get

- **A mount that has never had an encoder.** A listener who connects hears silence, not a `404`.
- **An encoder that drops, times out or is disconnected.** Listeners stay on the same connection and hear silence from the next frame. If the encoder died halfway through a frame, Quikcast finishes that frame with zeros first, which players skip over as one damaged frame.
- **The encoder comes back.** It connects as usual, with no `409 Conflict`, because silence is not a source. Listeners move to it at a whole-frame boundary. Players that cannot cope with a stream change may glitch or go quiet until they reconnect.
- **Counting.** Listeners on silence count as listeners everywhere: limits, `/api/listeners`, the status page and metrics. The mount shows no source while it is playing silence, and `/api/events` shows no `source.connected`.

## The silence format

Silence has to match the encoder, or players glitch when the live stream replaces it. Quikcast therefore copies the **format, sample rate and channels of the last stream it heard** on the mount. Until a stream has been heard, it uses the defaults:

```toml
[silence]
enabled = true
format = "mp3"        # "mp3" or "aac"
sample_rate = 44100   # Hz
channels = 2          # 1 or 2
```

A mount whose encoder sends AAC can override the format with `silence_format = "aac"`. (This only sets the silence for a mount that has never had an encoder; a file ignores it.) Set the sample rate and channels to what your encoder sends, so the very first listener on a fresh mount hears the same configuration as the encoder.

## Play a file instead

Silence can be replaced by an audio file of your own, played in a loop:

```toml
[[mounts]]
path = "/live.mp3"
secret_file = "secrets/live-source"
silence_file = "audio/be-right-back.mp3"
```

`silence_file` turns silence on for the mount by itself (unless it says `silence = false`). Set `[silence] file` to use one file on every mount that has silence on. Paths are relative to the config file.

- The file must be **MP3 or AAC (ADTS)**, between one second and 8 MiB, with one sample rate and channel mode throughout. ID3 tags are removed. Quikcast plays it back as it is, without decoding or converting it.
- **It should match your stream** in sample rate and channels (the bitrate may differ), or players hear a configuration change when listeners move on. The loop restarts without a pause, but a file that does not end where it began may click at the join.
- **A file never replaces a stream of a different kind.** If the last stream heard on the mount was AAC and the file is MP3, Quikcast plays generated silence in the stream's format instead, since an MP3 file cannot continue an AAC stream.
- A mount that has never had an encoder plays the file in its own format.

## With a backup stream

A mount's [`fallback`](/guide/fallback) comes first. Silence is the last resort, used only when no mount in the chain has a source. Listeners on silence move to a backup, or back to the main stream, as soon as one has audio. If a listener's backup stream drops, they go to silence again rather than disconnecting.

## Limits

- **MP3 and AAC (ADTS) only.** Ogg and FLAC mounts, and `audio/aacp` streams, keep today's behaviour: listeners are disconnected when the encoder drops. Quikcast cannot make a valid Ogg or FLAC stream out of nothing.
- **Configured mounts only.** Mounts an encoder creates on connection (see `allow_dynamic_mounts`) have no settings to carry it.
- **Same format.** A listener who heard MP3 silence cannot move to an AAC encoder, since that is a different stream type. Quikcast disconnects them after ten seconds so that they reconnect to the live stream.
- **Cost.** Silence is generated only while a mount has no source *and* at least one listener, and stops five seconds after the last listener leaves. It uses 64 kbit/s and no more memory than 32 KiB per mount.

::: tip Silence does not replace a longer source timeout
If your encoder stalls for a few seconds, [`limits.source_timeout_ms`](/reference/configuration#source-timeout-ms) decides when Quikcast gives up on it. Until then listeners hear nothing, because the stream just stops. Silence starts once the source is closed.
:::
