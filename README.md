# Quikcast

Rust audio-streaming data plane for RadioPlatform. The reviewed architecture and Icecast reference evidence are preserved, and continuous MP3, AAC ADTS, Vorbis/Ogg and Opus/Ogg delivery are implemented, alongside independent typed MPEG-TS HLS ingest and serving.

Use `cargo run --locked -- --config PATH` with [the example configuration](config/quikcast.example.toml) and its referenced machine-secret file. Read [the implementation and review notes](docs/milestone-2.md) for protocol behavior, bounds, ownership, metrics, and validation.

- [Architecture and runtime contracts](docs/architecture.md)
- [Resources, errors, dependencies, and validation](docs/engineering.md)
- [Protocol evidence and compatibility decisions](docs/protocol.md)
- [Milestone 1 review package](docs/review.md)
- [Reference harness instructions](tools/icecast-reference/README.md)

Run `cargo fmt --all --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --all`, and `cargo check --all-targets`.

[Milestone 3 proof and review notes](docs/milestone-3.md) retain real-client captures, sustained Linux resource measurements, churn, stopped-client tests and fuzzing. The local RSS investigation and interrupted tests are resolved. Dedicated-host capacity remains an open review gate. The user approved proceeding with development while dedicated-host capacity testing is deferred. [Milestone 4](docs/milestone-4.md) adds bounded ICY titles and mount-authenticated metadata updates. [Milestone 5](docs/milestone-5.md) adds frame-aligned MP3/AAC joins and bounded Ogg initialization/page handling. [Milestone 6](docs/milestone-6.md) adds independently managed MPEG-TS HLS with typed ingest, immutable segments, revision-checked playlists, and charged retention.
