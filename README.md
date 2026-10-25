# Quikcast

Quikcast is a standalone audio streaming server for internet radio and live broadcasts. It accepts audio from encoders, relays existing streams and serves HLS audio.

## Features

- Broadcast MP3, AAC, Opus, Vorbis and FLAC audio.
- Run multiple streams from one server.
- Relay an existing stream and configure backup streams.
- Serve HLS audio for compatible players.
- Restrict playback by IP address or country, or use signed listener URLs. Country lookup data is included.
- Enable a public status page or a private operator console.
- Monitor streams and manage connections through the management API, including 24-hour listener history.
- Serve HTTPS directly, or sit behind a proxy using `X-Forwarded-For` or PROXY protocol.
- Validate a configuration without starting the server: `quikcast --config quikcast.toml --check`.

## Get started

1. Download and extract the archive for your system from [GitHub Releases](https://github.com/RadioPlatform/QuikCast/releases). Binaries are available for Linux, macOS and Windows.
2. Copy the included `config/quikcast.example.toml` to `quikcast.toml`. Configure your stream, listening address and source password file using the [setup and configuration guide](docs/Writerside/topics/configuration.md).
3. Start Quikcast:

   ```sh
   ./quikcast --config quikcast.toml
   ```

   On Windows, use `quikcast.exe --config quikcast.toml`.

4. Connect an encoder such as BUTT using the address, port, username, password and stream path you configured. The example uses port `8000`, username `source` and stream path `/radio.mp3`.
5. While your encoder is broadcasting, open `http://localhost:8000/radio.mp3` in a compatible player. Replace `localhost` with your server address for remote listeners.

The example listens on the local machine. For remote access, follow the configuration guide to set up the listening address and HTTPS. Stop the server with Ctrl+C.

The downloaded binary includes the operator UI and country database. No Rust, Python or Node.js installation is needed to run it. Linux downloads require Ubuntu 22.04 or an equivalent system with glibc 2.35 or newer.

## Guides

- [Configuration and setup](docs/Writerside/topics/configuration.md) — streams, passwords, listening addresses and settings.
- [Operator console](docs/Writerside/topics/operator-ui.md) — public status and private stream management.
- [Relaying streams](docs/Writerside/topics/continuous-relays.md) — upstream streams and backup connections.
- [Fallback streams](docs/Writerside/topics/fallback-mounts.md) — keep serving audio when a source is unavailable.
- [Listener access](docs/Writerside/topics/listener-access.md) — IP, country and player restrictions.
- [Expiring listener links](docs/Writerside/topics/signed-listener-urls.md) — control access with signed URLs.
- [HLS audio](docs/Writerside/topics/hls-audio-containers.md) — supported formats and publishing audio.
- [Management API](docs/Writerside/topics/management-api.md) — inspect streams and manage connections.
- [Monitoring](docs/Writerside/topics/observability.md) — health checks, metrics and logs.

For source builds and development details, see the [engineering documentation](docs/Writerside/topics/engineering.md).
