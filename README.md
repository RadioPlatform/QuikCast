# Quikcast

Standalone Rust encoded-audio distribution server. Continuous MP3, AAC ADTS, Vorbis/Ogg, Opus/Ogg, FLAC/Ogg and native FLAC (`audio/flac`) delivery, bounded HTTP/HTTPS continuous relays with ordered sticky upstream failover, and independent typed MPEG-TS, packed AAC/MP3 and fMP4 AAC/FLAC HLS ingest/serving are implemented.

Read the [complete configuration guide](docs/Writerside/topics/configuration.md) for every field, defaults and validation limits, credentials, multiple mounts, relays, HLS, proxy/TLS requirements and atomic SIGHUP reload/restart behavior.

Use `cargo run --locked -- --config PATH` with [the example configuration](config/quikcast.example.toml) and its referenced machine-secret file. Read [the implementation and review notes](docs/Writerside/topics/milestone-2.md) for protocol behavior, bounds, ownership, metrics, and validation.

Native FLAC supports bounded initialization caching and frame-aligned late joins. It preserves source bytes and never interleaves ICY. Ogg FLAC is also supported through the existing Ogg page transport with `audio/ogg` or `application/ogg`, separate from native FLAC framing. See the [native FLAC review](docs/Writerside/topics/native-flac-review.md) and [Ogg FLAC review](docs/Writerside/topics/ogg-flac-review.md) for bounds, encoder/decode evidence and the outstanding manual BUTT validation. FLAC HLS and new relay compatibility work are outside these milestones.

Optional [listener access control](docs/Writerside/topics/listener-access.md) supports bounded global and per-mount IP/CIDR, User-Agent and country restrictions using a bundled IPv4/IPv6 MMDB or an operator-provided database. Global policy also applies to public HLS playback. Continuous encoders may separately use [mount-local source IP ACLs](docs/Writerside/topics/configuration.md#source-ingest-ip-access-control), in addition to their source credentials.

Optional [signed expiring listener URLs](docs/Writerside/topics/signed-listener-urls.md) protect continuous requested mounts and HLS public streams with stateless HMAC-SHA-256 capabilities issued by external applications. Public playback remains the default.

Optional [embedded operator UI](docs/Writerside/topics/operator-ui.md) provides a compact public status page or private session-authenticated console. It is disabled by default, ships in the server binary, and reuses existing management actions. Configuration remains file-driven.

## Build and run locally

Install the Rust toolchain (`rustc` and `cargo`). Python, Docker and FFmpeg are only used by optional test tooling; the server runs directly as a Rust binary.

The current local development setup is preserved in ignored `secrets/dev/quikcast.toml`, with its existing separate source/HLS secret files beside it. These local files are not distributed with a fresh clone. From the project directory:

```sh
cargo run --locked -- --config secrets/dev/quikcast.toml
```

Cargo builds the debug binary and runs it in the foreground. Stop it with Ctrl+C for graceful shutdown. Only one server can use these ports at a time; stop an existing instance first.

For an optimized build:

```sh
cargo build --release --locked
./target/release/quikcast --config secrets/dev/quikcast.toml
```

After building, running the binary does not require Cargo. Keep the configuration and referenced secrets outside `target/`, since `cargo clean` removes that directory. Paths in the configuration resolve relative to its own directory.

The current dev configuration binds public streaming to `127.0.0.1:8000` and private health/metrics/HLS management to `127.0.0.1:9090`. BUTT uses username `source`, the existing source secret, and mount `/radio.mp3`. Listen at `http://127.0.0.1:8000/radio.mp3` while a source is connected. Check readiness with:

```sh
curl --fail http://127.0.0.1:9090/health/ready
```

A restart clears in-memory HLS objects; the test HLS playlist must be republished afterward. Continuous sources can reconnect using the same credentials.

For a fresh setup, copy `config/quikcast.example.toml` into an ignored local configuration directory, create its referenced high-entropy secret file, and pass that configuration path to `--config`. HLS is optional and requires its own distinct secret when enabled.

- [Architecture and runtime contracts](docs/Writerside/topics/architecture.md)
- [Resources, errors, dependencies, and validation](docs/Writerside/topics/engineering.md)
- [Protocol evidence and compatibility decisions](docs/Writerside/topics/protocol.md)
- [Milestone 1 review package](docs/Writerside/topics/review.md)
- [Reference harness instructions](tools/icecast-reference/README.md)

Run `cargo fmt --all --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --all`, and `cargo check --all-targets`.

[Milestone 3 proof and review notes](docs/Writerside/topics/milestone-3.md) retain real-client captures, sustained Linux resource measurements, churn, stopped-client tests and fuzzing. The local RSS investigation and interrupted tests are resolved. Dedicated-host capacity remains an open review gate. The user approved proceeding with development while dedicated-host capacity testing is deferred. [Milestone 4](docs/Writerside/topics/milestone-4.md) adds bounded ICY titles and mount-authenticated metadata updates. [Milestone 5](docs/Writerside/topics/milestone-5.md) adds frame-aligned MP3/AAC joins and bounded Ogg initialization/page handling. [Milestone 6](docs/Writerside/topics/milestone-6.md) adds independently managed MPEG-TS HLS with typed ingest, immutable segments, revision-checked playlists, and charged retention.

Native operations are documented in [the management API guide](docs/Writerside/topics/management-api.md), with the [milestone review and remaining feature gaps](docs/Writerside/topics/native-management-review.md). Configure a dedicated `[management]` token or token file to enable authenticated `/api` access on the administration listener.

Authenticated operators can start one-way drain with `POST /api/server/drain`: new continuous admissions and HLS producer mutations receive 503, existing streams and HLS playback continue, and readiness becomes 503. See the [drain lifecycle review](docs/Writerside/topics/drain-lifecycle-review.md) for the admission boundary and shutdown behavior.

[Continuous relays and operator runbook](docs/Writerside/topics/continuous-relays.md) cover dedicated relay mounts, upstream authentication, ICY normalization, up to eight ordered upstreams, sticky failover, retry/backoff, stop/reconnect, drain and native `/api/relays` inspection. The [feature roadmap](docs/Writerside/topics/feature-roadmap.md) keeps feature freeze and satisfactory manual validation ahead of profiling/optimization. The earlier audit’s profiling recommendation is superseded.

[Feature freeze declared 2026-10-08](docs/Writerside/topics/feature-freeze.md): the existing standalone engine, complete continuous relays and operator documentation are the frozen scope. Follow the [manual validation checklist](docs/Writerside/topics/manual-validation.md); profiling/optimization remains blocked until that gate is satisfactory.

[Continuous fallback mounts](docs/Writerside/topics/fallback-mounts.md) route new listener requests through configured chains of up to eight mounts. Existing listeners stay on their selected generation when the primary returns. See the [completion review](docs/Writerside/topics/fallback-mounts-review.md) for ownership, limits and race tests.

[HLS audio containers and immutable objects](docs/Writerside/topics/hls-audio-containers.md) documents typed formats, initialization uploads, playlist maps, retention, exact-byte serving and FFmpeg validation.

[HLS HTTP semantics](docs/Writerside/topics/hls-http-semantics.md) covers single byte ranges, conditional GET/HEAD, immutable caching, and retention behavior.

Operational counters, snapshots, reset semantics and metrics are documented in [the observability guide](docs/Writerside/topics/observability.md).
