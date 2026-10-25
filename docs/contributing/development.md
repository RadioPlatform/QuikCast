# Development

## Requirements

- A recent stable [Rust toolchain](https://rustup.rs/).
- Optional: `ffmpeg` and `curl` for manual testing.
- Optional: Node.js 20 or newer, only for the [operator console](#working-on-the-console) and [these docs](/contributing/documentation).

## Build and run

```sh
cargo build                 # debug build
cargo build --release --locked

# Create a local config and secret (the secrets/ folder is git-ignored)
mkdir -p secrets/dev
openssl rand -hex 16 > secrets/dev/radio-source
cp config/quikcast.example.toml secrets/dev/quikcast.toml

cargo run -- --config secrets/dev/quikcast.toml --check
cargo run -- --config secrets/dev/quikcast.toml
```

::: tip Debug builds start slowly
The first start of a debug build validates the embedded country database and can take around 15 seconds. Release builds start almost instantly.
:::

## Test

```sh
cargo test                        # everything
cargo test --lib access           # tests whose name contains "access"
cargo test --test tls_proxy       # one integration file
```

| Where | What |
|---|---|
| `src/**` (`#[cfg(test)]`) | Unit and property tests next to the code. |
| `tests/streaming.rs` | Real sockets: sources, listeners, ICY, limits, drain. |
| `tests/relays.rs` | Relay behaviour against local fake upstreams. |
| `tests/hls_audio.rs` | HLS ingest and playback end to end. |
| `tests/reload.rs`, `tests/config_diagnostics.rs` | Reload and startup diagnostics. |
| `tests/tls_proxy.rs` | Native TLS and PROXY protocol. |
| `tests/ui.rs` | The operator console routes. |
| `fuzz/` | `cargo-fuzz` targets for hostile input. |

## Quality gates

Before opening a pull request:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`unwrap()` and `expect()` are denied by lint in production code. Use typed errors.

## Working on the console

The console is plain JavaScript and Tailwind CSS compiled into the binary. The generated `ui/style.css` is checked in, so building Quikcast never needs Node.

```sh
cd ui
npm ci
npm run build          # after changing theme.css, HTML or JS
npm run format:check && npm run lint && npm test
cd .. && cargo test --test ui
```

## Reference tools

`tools/` holds scripts used to compare behaviour with Icecast, capture protocol traces and measure capacity. They are for maintainers, are not needed to build or run Quikcast, and write their output to the git-ignored `evidence/` folder. Historical design notes and the evidence from those runs are archived in `docs/internal/`.

## Pull request checklist

- [ ] Tests cover the change (including the failure case).
- [ ] `cargo fmt`, `clippy` and `cargo test` pass.
- [ ] No new unbounded buffer, queue or task (see [Architecture](/contributing/architecture#invariants)).
- [ ] User-facing behaviour is documented in `docs/`.
- [ ] New settings are added to `config/quikcast.reference.toml` and the [configuration reference](/reference/configuration).
