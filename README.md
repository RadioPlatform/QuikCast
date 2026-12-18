# Quikcast

Quikcast is a live audio streaming server for internet radio and broadcasts. Encoders publish to named mounts over the Icecast source protocol, and listeners play them over HTTP, HLS or MPEG-DASH. It is one binary with one TOML configuration file, and it passes audio through without re-encoding.

**Documentation: <https://quikcastdocs.streamafrica.net/>**

## Features

- **Formats:** MP3, AAC, Opus, Vorbis and FLAC, with many streams on one server.
- **Encoders:** works with BUTT, Liquidsoap, FFmpeg and other Icecast-style encoders, and answers the Icecast admin stats API for existing control panels.
- **Resilience:** backup streams when a source drops, silence or a looped file to keep listeners connected, and relays of other stations with backup upstreams.
- **Scaling:** primary and replica servers to spread listeners across machines.
- **Adaptive streaming:** HLS and MPEG-DASH audio for browsers and phone apps, from segments pushed to a private ingest API or from a directory another program writes.
- **Access control:** allow or block by IP address, country, ASN or player with a small rules language, or use expiring signed links your own app issues. Country and ASN data is included.
- **HTTPS:** built in with certificate reloads, or run behind a proxy using `X-Forwarded-For` or PROXY protocol.
- **Operations:** an operator console, a public status page, a JSON management API with listener events and 24-hour history, Prometheus metrics, config reloads without dropping listeners, and `--check` to validate a configuration without starting the server.
- **Client libraries:** a [PHP client](https://quikcastdocs.streamafrica.net/clients/php) for the management API.

Quikcast does not encode or mix audio, schedule playlists or keep long-term listener history. Pair it with Liquidsoap or FFmpeg for that. See [What is Quikcast?](https://quikcastdocs.streamafrica.net/guide/introduction).

## Get started

1. Install on Linux (x86_64 or arm64, glibc 2.35 or newer) with the script. It installs `quikcast` and the `qc` helper into `/usr/local/bin`:

   ```sh
   curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh
   ```

   A Docker image for x86_64 and arm64 is published at `ghcr.io/radioplatform/quikcast`. See [Install](https://quikcastdocs.streamafrica.net/guide/installation).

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

4. Connect an encoder to port `8000`, mount `/radio.mp3`, username `source`, and open `http://localhost:8000/radio.mp3` in a player.

The [quickstart](https://quikcastdocs.streamafrica.net/guide/quickstart) walks through it step by step. The download already includes the operator console and country database, so you need no Rust, Python or Node.js to run it.

## Documentation

Everything is at <https://quikcastdocs.streamafrica.net/>. Good places to start:

- **Getting started:** [What is Quikcast?](https://quikcastdocs.streamafrica.net/guide/introduction), [Install](https://quikcastdocs.streamafrica.net/guide/installation), [Quickstart](https://quikcastdocs.streamafrica.net/guide/quickstart), [Connect an encoder](https://quikcastdocs.streamafrica.net/guide/connect-encoder)
- **Streaming:** [Mounts](https://quikcastdocs.streamafrica.net/guide/mounts), [Backup streams](https://quikcastdocs.streamafrica.net/guide/fallback), [Silence](https://quikcastdocs.streamafrica.net/guide/silence), [Relays](https://quikcastdocs.streamafrica.net/guide/relays), [Primary and replica](https://quikcastdocs.streamafrica.net/guide/replicas), [HLS](https://quikcastdocs.streamafrica.net/guide/hls), [MPEG-DASH](https://quikcastdocs.streamafrica.net/guide/dash), [Icecast-compatible API](https://quikcastdocs.streamafrica.net/guide/icecast-api)
- **Security:** [Access control](https://quikcastdocs.streamafrica.net/guide/access-control), [Rules](https://quikcastdocs.streamafrica.net/guide/rules), [Signed links](https://quikcastdocs.streamafrica.net/guide/signed-urls), [HTTPS and proxies](https://quikcastdocs.streamafrica.net/guide/https-and-proxies)
- **Running it:** [Operator console](https://quikcastdocs.streamafrica.net/guide/operator-console), [Monitoring](https://quikcastdocs.streamafrica.net/guide/monitoring), [Production checklist](https://quikcastdocs.streamafrica.net/guide/production), [Troubleshooting](https://quikcastdocs.streamafrica.net/guide/troubleshooting)
- **Reference:** [Configuration](https://quikcastdocs.streamafrica.net/reference/configuration), [Config generator](https://quikcastdocs.streamafrica.net/reference/config-generator), [Command line](https://quikcastdocs.streamafrica.net/reference/cli), [Management API](https://quikcastdocs.streamafrica.net/reference/management-api), [Metrics](https://quikcastdocs.streamafrica.net/reference/metrics)
- **[Changelog](https://quikcastdocs.streamafrica.net/changelog)** for what changed in each release.

The source of the documentation is in [`docs/`](docs/), and [`docs/README.md`](docs/README.md) explains how to work on it.

## Security

Report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md).

## License

Quikcast is released under the [MIT License](LICENSE). The bundled country and ASN databases in [`assets/geoip/`](assets/geoip/) are third-party data under their own terms, described in that folder's README.
