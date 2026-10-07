# Quikcast

Rust audio-streaming data plane for RadioPlatform. The reviewed architecture and Icecast reference evidence are preserved, and the milestone 2 opaque MP3 vertical slice is implemented.

Use `cargo run --locked -- --config PATH` with [the example configuration](config/quikcast.example.toml) and its referenced machine-secret file. Read [the implementation and review notes](docs/milestone-2.md) for protocol behavior, bounds, ownership, metrics, and validation.

- [Architecture and runtime contracts](docs/architecture.md)
- [Resources, errors, dependencies, and validation](docs/engineering.md)
- [Protocol evidence and compatibility decisions](docs/protocol.md)
- [Milestone 1 review package](docs/review.md)
- [Reference harness instructions](tools/icecast-reference/README.md)

Run `cargo fmt --all --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --all`, and `cargo check --all-targets`.

[Milestone 3 proof and review notes](docs/milestone-3.md) retain real-client captures, sustained Linux resource measurements, churn, stopped-client tests and fuzzing. Dedicated-host capacity and the long-run allocator conclusion remain open review gates. Later milestones remain ICY → AAC/Ogg → independent MPEG-TS HLS.
