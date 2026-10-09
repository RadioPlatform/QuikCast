# Quikcast

Quikcast is an audio streaming server for internet radio and live broadcasts. It accepts audio from encoders, relays existing streams and serves HLS audio.

Encoders such as BUTT supply the audio. Quikcast serves it to connected players and applies any configured access restrictions. HLS requires audio segments prepared by an external producer.

Quikcast runs on Linux, macOS and Windows. Streams and credentials are configured in a file. The application includes a country lookup database and an optional web interface for public status or private administration.

## Setup

1. Download the archive for your system from [GitHub Releases](https://github.com/RadioPlatform/QuikCast/releases) and extract it.
2. Use the included example configuration to set your server address, stream path and source credentials. Follow the [configuration guide](configuration.md) for setup and HTTPS deployment.
3. Start Quikcast and connect your encoder using those settings.
4. Open the stream URL in a compatible player to check playback.

Continuous streams support MP3, AAC, Opus, Vorbis and FLAC. The encoder and player must both support the selected format.

## Streaming options

- [Encoder streams](configuration.md): accept audio directly from an encoder.
- [Continuous relays](continuous-relays.md): pull an upstream stream, with optional backup connections.
- [Fallback streams](fallback-mounts.md): route new listeners to another stream when the primary source is unavailable.
- [HLS publishing](hls-audio-containers.md): upload prepared audio segments and publish playlists. See [HLS playback](hls-http-semantics.md) for caching and download behavior.

## Administration and access

- [Operator console](operator-ui.md): inspect stream activity, manage connections or display public status.
- [Listener access](listener-access.md): restrict playback by IP address, country or player.
- [Expiring listener links](signed-listener-urls.md): authorize playback with signed URLs.
- [Management API](management-api.md): inspect streams and manage connections over HTTP.
- [Monitoring](observability.md): health checks, metrics and logs.
