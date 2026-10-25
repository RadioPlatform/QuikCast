# Architecture

How Quikcast is built and the rules that keep it fast and safe. Read this before changing the streaming core.

## The big picture

Quikcast is a **data-plane** service: it moves already-encoded audio from encoders to listeners. It never decodes, encodes, transcodes or runs media tools. That keeps CPU use low and the design small.

```mermaid
flowchart LR
  E[Encoder] --> P[Protocol boundary<br/>PUT / SOURCE]
  P --> S[Source session<br/>one per mount]
  S --> R[Bounded ring<br/>per generation]
  R --> L[Listeners<br/>HTTP + ICY]
  U[HLS producer] --> I[Typed HLS ingest]
  I --> H[Immutable segments<br/>and playlists]
  H --> C[HLS clients]
```

The two media subsystems are **independent**. A continuous source dropping does not end HLS, and HLS ending does not affect a mount.

## Two listeners

| Listener | Setting | Serves |
|---|---|---|
| Public | `listen` | Audio, encoders, `/hls/`, `/api/metadata`, `/ui` |
| Admin | `admin_listen` (loopback only) | `/health/*`, `/metrics`, `/api`, `/internal/v1/hls/`, `/ui` |

Each has its own connection and handshake budget, so a flood on the public side can never lock out health checks or management.

## Source code map

| Area | Where | Responsibility |
|---|---|---|
| Entry point | `src/main.rs` | Arguments, logging, signals, reload loop. |
| Server | `src/server.rs` | Accept loops, per-connection handling, routing, shutdown. |
| Config | `src/config.rs`, `src/reload.rs` | Typed TOML, validation, atomic snapshots, SIGHUP. |
| Protocol | `src/protocol.rs`, `src/ingest.rs` | Request parsing, source admission and ingest. |
| Mounts | `src/mounts.rs`, `src/ring.rs` | Source generations, listeners, the bounded ring. |
| Media | `src/media/` | MP3, ADTS, Ogg and FLAC frame/page parsing. No decoding. |
| Listeners | `src/listener.rs`, `src/icy.rs`, `src/transport.rs` | Response bodies, ICY metadata, write progress. |
| Access | `src/access.rs`, `src/client.rs`, `src/listener_auth.rs`, `src/trusted_proxies.rs`, `src/proxy_protocol.rs`, `src/tls.rs` | IP, country, User-Agent, signed links, client identity, PROXY protocol, TLS. |
| Relays and fallback | `src/relay/`, `src/fallback.rs` | Upstream pulling, failover, backup routing. |
| HLS | `src/hls/` | Registry, store, container validation, playlists, serving. |
| Operations | `src/management.rs`, `src/metrics.rs`, `src/history.rs`, `src/lifecycle.rs`, `src/ui.rs` | API, metrics, listener history, drain, console. |

## Invariants

These are non-negotiable. Reviews check them.

1. **Listeners never backpressure sources.** A slow listener cannot delay ingest or hold back eviction. It gets disconnected instead.
2. **Everything is bounded.** Every queue, ring, request body, upload, buffer, registry and task population has a limit.
3. **No lock is held across I/O or `.await`.**
4. **Old generations cannot touch new ones.** Cleanup of an old source generation never mutates or releases state belonging to its successor.
5. **Published HLS objects are immutable**, and a visible playlist only references fully uploaded, validated objects.
6. **One mount's bad traffic cannot affect another.**
7. **Client disconnects never panic.**
8. **No unbounded task spawning**, and no per-chunk tasks or unbounded per-listener channels.
9. **Every long-lived task has an owner**, a cancellation path and a join.
10. **No `unsafe`** in Quikcast's own code (`unsafe_code = "forbid"`).

## Generations and the ring

Each time a source connects to a mount it starts a **generation** with its own ring: a fixed-size buffer of immutable chunks. Listeners hold a cursor into the ring of the generation they joined. When the source ends, that generation ends and its listeners finish; a new connection starts a new generation. A listener that falls behind the ring's tail is disconnected.

Audio is stored once and listeners share references to it (`Bytes`), so fan-out copies pointers, not audio.

## Configuration snapshots

Configuration is parsed into typed structures and compiled into an immutable **snapshot** (credentials, rules, relays, UI, TLS acceptor). Requests read the current snapshot atomically through `ArcSwap`. A reload builds a complete new snapshot first; only if everything succeeds is it swapped in. This is why a failed reload leaves the server untouched, and why long-lived streams never see half-applied settings.

Settings that cannot change safely at runtime (bind addresses, limits, the mount list) are compared on reload and trigger a "restart required" refusal.

## Admission and budgets

Before accepting a listener or source, Quikcast reserves from semaphores: global connections, handshakes, listeners, per-mount listeners. Startup refuses configurations whose worst-case reservations exceed `retained_audio_budget`. See [Capacity and limits](/reference/limits).

## Error handling

Errors are typed, not strings. Each maps to a fixed public message and status code, and details stay in logs. Anything that would reveal policy (access denials, signature failures) deliberately returns the same generic `403`.

## Things Quikcast deliberately is not

Transcoding, an auto-DJ, source takeover and priorities, user accounts, a database, clustering, and full Icecast admin compatibility. A request for any of these needs an explicit decision, not a drive-by change.
