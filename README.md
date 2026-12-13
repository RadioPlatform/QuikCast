# Quikcast

Quikcast is a standalone audio streaming server for internet radio and live broadcasts. It accepts audio from encoders, relays existing streams and serves HLS audio.

## Features

- Broadcast MP3, AAC, Opus, Vorbis and FLAC audio.
- Run multiple streams from one server.
- Relay an existing stream and configure backup streams.
- Serve HLS and MPEG-DASH audio for compatible players.
- Restrict playback by IP address or country, or use signed listener URLs. Country lookup data is included.
- Enable a public status page or a private operator console.
- Monitor streams and manage connections through the management API, including 24-hour listener history.
- Serve HTTPS directly, or sit behind a proxy using `X-Forwarded-For` or PROXY protocol.
- Validate a configuration without starting the server: `quikcast --config quikcast.toml --check`.

## Get started

1. Install on Linux with `curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh`. It installs `quikcast` and the `qc` update helper into `/usr/local/bin` (see [Install](docs/guide/installation.md)). You can also run the [Docker image](docs/guide/installation.md#docker).
2. Create a password file and a three-line `quikcast.toml`:

   ```toml
   [[mounts]]
   path = "/radio.mp3"
   secret_file = "secrets/radio-source"
   ```

3. Check and start it:

   ```sh
   quikcast --config quikcast.toml --check
   quikcast --config quikcast.toml
   ```

4. Connect an encoder such as BUTT to port `8000`, mount `/radio.mp3`, username `source`, and open `http://localhost:8000/radio.mp3` in a player.

The [quickstart](docs/guide/quickstart.md) walks through it step by step. The download includes the operator console and country database, so you need no Rust, Python or Node.js to run it. Linux downloads require glibc 2.35 or newer (Ubuntu 22.04 or equivalent).

## Documentation

The documentation is published at <https://quikcastdocs.streamafrica.net/>. The source lives in [`docs/`](docs/) and is built with VitePress (`cd docs && npm ci && npm run dev`).

- **Guide:** [What is Quikcast?](docs/guide/introduction.md), [Install](docs/guide/installation.md), [Quickstart](docs/guide/quickstart.md), [Connect an encoder](docs/guide/connect-encoder.md)
- **Streaming:** [Mounts](docs/guide/mounts.md), [Backup streams](docs/guide/fallback.md), [Relays](docs/guide/relays.md), [HLS](docs/guide/hls.md), [MPEG-DASH](docs/guide/dash.md)
- **Security:** [Access control](docs/guide/access-control.md), [Signed links](docs/guide/signed-urls.md), [HTTPS and proxies](docs/guide/https-and-proxies.md)
- **Running it:** [Operator console](docs/guide/operator-console.md), [Monitoring](docs/guide/monitoring.md), [Production checklist](docs/guide/production.md), [Troubleshooting](docs/guide/troubleshooting.md)
- **Reference:** [Configuration](docs/reference/configuration.md), [Management API](docs/reference/management-api.md), [Metrics](docs/reference/metrics.md)

## License

Quikcast is released under the [MIT License](LICENSE). The bundled country and ASN databases in [`assets/geoip/`](assets/geoip/) are third-party data under their own terms, described in that folder's README.
