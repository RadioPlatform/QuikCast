# Connect an encoder

An **encoder** captures your microphone, mixer or playlist, compresses it and sends it to Quikcast. Anything that can broadcast to Icecast works, with the same few settings.

## The values you need

| Setting | Value | Where it comes from |
|---|---|---|
| Server type | Icecast | Quikcast speaks the Icecast source protocol. |
| Host | Your server's address, for example `127.0.0.1` | The machine running Quikcast. |
| Port | `8000` | Your `listen` setting. |
| Mount or mountpoint | `/radio.mp3` | The `path` of the mount. |
| Username | `source` | The mount's `username` (default `source`). |
| Password | The contents of the mount's secret file | `secret_file`. |

::: tip Which format?
The file extension in the mount name does not choose the format. What your encoder sends decides it. See the [supported formats](/guide/mounts#supported-formats). MP3 and AAC work almost everywhere.
:::

## Pick your software

Every tool below connects the same way. Choose its **Icecast** (or **Icecast 2**) server type and enter [the values above](#the-values-you-need).

| Software | Platform | Where the setting lives |
|---|---|---|
| [BUTT](#butt) | Windows, macOS, Linux | Settings → Main → Server |
| [Mixxx](#mixxx) | Windows, macOS, Linux | Preferences → Live Broadcasting |
| [Liquidsoap](#liquidsoap) | Linux, macOS, Windows | `output.icecast` in your script |
| [FFmpeg](#ffmpeg) | All | An `icecast://` output URL |
| [DarkIce](#darkice) | Linux | `[icecast2-0]` in `darkice.cfg` |
| [GStreamer](#gstreamer) | All | The `shout2send` element |
| VirtualDJ | Windows, macOS | Broadcast settings, server type Icecast |
| Traktor | Windows, macOS | Preferences → Broadcasting, server type Icecast |
| Audio Hijack | macOS | The Broadcast block, server type Icecast |
| SAM Broadcaster | Windows | Encoder settings, server type Icecast |
| Winamp with the Edcast DSP | Windows | Encoder type Icecast 2 |

## BUTT

[BUTT](https://danielnoethen.de/butt/) (broadcast using this tool) is a popular free encoder.

1. Open **Settings → Main → Server → ADD**.
2. Fill in:
   - **Name:** anything, for example `Quikcast`
   - **Type:** `Icecast`
   - **Address:** your server address
   - **Port:** `8000`
   - **Password:** your source password
   - **Icecast mountpoint:** `/radio.mp3`
   - **Icecast user:** `source`
3. Under **Audio**, pick the codec (MP3 at 128 kbit/s is a good start) and your input device.
4. Close the settings and press the **play** button.

## Liquidsoap

[Liquidsoap](https://www.liquidsoap.info/) is the usual choice when you want playlists or a live DJ taking over from automation. It decides what plays; Quikcast delivers it.

```ruby
radio = playlist("/music")

output.icecast(
  %mp3(bitrate=128),
  host="127.0.0.1",
  port=8000,
  user="source",
  password="REPLACE_WITH_YOUR_PASSWORD",
  mount="/radio.mp3",
  radio
)
```

## FFmpeg

Good for testing, or for streaming a file on a loop:

```sh
ffmpeg -re -stream_loop -1 -i music.mp3 -c:a copy \
  -content_type audio/mpeg -f mp3 \
  "icecast://source:YOUR_PASSWORD@127.0.0.1:8000/radio.mp3"
```

For other formats change the content type to the one in the [supported formats](/guide/mounts#supported-formats) table.

## Mixxx

[Mixxx](https://mixxx.org/) is free DJ software that can broadcast live.

1. Open **Preferences → Live Broadcasting** and create a new connection.
2. Fill in:
   - **Type:** `Icecast 2`
   - **Host:** your server address
   - **Port:** `8000`
   - **Mount:** `/radio.mp3`
   - **Login:** `source`
   - **Password:** your source password
3. Pick the encoding (MP3 or Ogg Vorbis) and enable **Live Broadcasting**.

Mixxx sends the track title for you.

## DarkIce

[DarkIce](http://www.darkice.org/) is a command-line encoder for Linux that streams from a sound card. Add a section to `darkice.cfg`:

```ini
[icecast2-0]
bitrateMode = cbr
format      = mp3
bitrate     = 128
server      = 127.0.0.1
port        = 8000
password    = REPLACE_WITH_YOUR_PASSWORD
mountPoint  = radio.mp3
name        = My station
```

DarkIce always connects as the user `source`, so keep the mount's default `username`.

## GStreamer

For scripts and embedded devices, GStreamer's `shout2send` element speaks the same protocol:

```sh
gst-launch-1.0 -e autoaudiosrc ! audioconvert ! lamemp3enc bitrate=128 ! \
  shout2send ip=127.0.0.1 port=8000 username=source \
  password=YOUR_PASSWORD mount=/radio.mp3
```

## AzuraCast and other control panels

Panels built on Icecast can take Quikcast in as a **remote relay** and show its listener count and listener list. For AzuraCast, add the remote relay on the station, choose the Icecast type, and give it Quikcast's address, the mount and the admin password. Quikcast answers with Icecast's admin API, so the panel needs no changes. Enable `[icecast_admin]` first and follow [Icecast-compatible admin API](/guide/icecast-api). Field names vary a little between panel versions.

## Other encoders

Any software with an **Icecast** or **Icecast 2** server type works. Choose it, then enter the host, port, mount, username and password from [the values above](#the-values-you-need). Playout and automation tools, DJ software and hardware streaming boxes all follow this pattern.
## Updating the song title

MP3 and AAC listeners can see "now playing" text. Most encoders send it for you. You can also send it yourself with the source password:

```sh
curl -u source:YOUR_PASSWORD \
  "http://127.0.0.1:8000/api/metadata?mount=/radio.mp3&mode=updinfo&song=Artist+-+Title"
```

Icecast-compatible software that sets titles itself (Liquidsoap's `output.icecast`, BUTT, Mixxx) sends the same request to `/admin/metadata` or the older `/admin/metadata.xsl`, with the source username and password. Quikcast accepts both on the streaming port. `artist` and `title` are combined as "artist - title" when `song` is missing.

If your software sends titles in a legacy character set, add `&charset=ISO-8859-1` (or set `charset` on the mount, see [configuration](/reference/configuration#charset)) and Quikcast converts it to UTF-8.

Ogg and FLAC streams carry titles inside the audio itself, so this call does not apply to them.

## Failed logins

After 10 wrong passwords within 60 seconds, an address gets `429 Too Many Requests` with `Retry-After` until the minute is over, even with the right password. The count is kept per mount, and title updates are counted apart from encoder connections, so a script with an old password does not lock out the encoder. Mounts that encoders create themselves share one count. An encoder already on air is not affected.

IPv6 addresses count by /64 network. Addresses in [`throttle_exempt_ips`](/reference/configuration#throttle-exempt-ips) are not limited. If encoders reach Quikcast through a proxy, set [`trusted_proxies`](/reference/configuration#trusted-proxies): otherwise they all share the proxy's address, and one wrong password can lock out the others on that mount.

## What if it does not connect?

An error such as `401`, `403`, `404`, `409`, `415` or `429` has a known cause. See [My encoder cannot connect](/guide/troubleshooting#my-encoder-cannot-connect).
