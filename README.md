# Quikcast

Standalone Rust encoded-audio distribution server. Continuous MP3, AAC ADTS, Vorbis/Ogg and Opus/Ogg delivery, bounded HTTP/HTTPS continuous relays, and independent typed MPEG-TS HLS ingest/serving are implemented.

Use `cargo run --locked -- --config PATH` with [the example configuration](config/quikcast.example.toml) and its referenced machine-secret file. Read [the implementation and review notes](docs/milestone-2.md) for protocol behavior, bounds, ownership, metrics, and validation.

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

- [Architecture and runtime contracts](docs/architecture.md)
- [Resources, errors, dependencies, and validation](docs/engineering.md)
- [Protocol evidence and compatibility decisions](docs/protocol.md)
- [Milestone 1 review package](docs/review.md)
- [Reference harness instructions](tools/icecast-reference/README.md)

Run `cargo fmt --all --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --all`, and `cargo check --all-targets`.

[Milestone 3 proof and review notes](docs/milestone-3.md) retain real-client captures, sustained Linux resource measurements, churn, stopped-client tests and fuzzing. The local RSS investigation and interrupted tests are resolved. Dedicated-host capacity remains an open review gate. The user approved proceeding with development while dedicated-host capacity testing is deferred. [Milestone 4](docs/milestone-4.md) adds bounded ICY titles and mount-authenticated metadata updates. [Milestone 5](docs/milestone-5.md) adds frame-aligned MP3/AAC joins and bounded Ogg initialization/page handling. [Milestone 6](docs/milestone-6.md) adds independently managed MPEG-TS HLS with typed ingest, immutable segments, revision-checked playlists, and charged retention.

Native operations are documented in [the management API guide](docs/management-api.md), with the [milestone review and remaining feature gaps](docs/native-management-review.md). Configure a dedicated `[management]` token or token file to enable authenticated `/api` access on the administration listener.

Authenticated operators can start one-way drain with `POST /api/server/drain`: new continuous admissions and HLS producer mutations receive 503, existing streams and HLS playback continue, and readiness becomes 503. See the [drain lifecycle review](docs/drain-lifecycle-review.md) for the admission boundary and shutdown behavior.

[Continuous relays and operator runbook](docs/continuous-relays.md) cover dedicated relay mounts, upstream authentication, ICY normalization, retry/backoff, stop/reconnect, drain and native `/api/relays` inspection. The [feature roadmap](docs/feature-roadmap.md) keeps feature freeze and satisfactory manual validation ahead of profiling/optimization. The earlier audit’s profiling recommendation is superseded.
