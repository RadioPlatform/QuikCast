# Relay another station

A **relay** makes Quikcast pull an existing stream from somewhere else and publish it on one of your mounts. People use relays to rebroadcast a partner station, build an edge server closer to listeners, or keep a backup feed warm.

```mermaid
flowchart LR
  O["Origin stream<br/>https://origin.example/live"] -->|Quikcast pulls| R["Relay"]
  R --> M["Your mount<br/>/remote.mp3"]
  M --> L1["Listeners"]
  M --> L2["Listeners"]
```

## Set up a relay

A relay needs two things: a mount to publish on, and a `[[relays]]` block saying where to pull from.

```toml
[[mounts]]
path = "/remote.mp3"
secret_file = "secrets/remote-local"   # still required, see note below

[[relays]]
mount = "/remote.mp3"
url = "https://origin.example/live"
```

Listeners now play `http://your-server:8000/remote.mp3`.

::: info The relay owns the mount
While a relay is configured for a mount, no encoder can connect to it, even if the relay is stopped. The mount still needs a password in its own block because the relay publishes through it.
:::

## Add backup upstreams

List more than one upstream with `upstreams`. If the first fails, Quikcast moves to the next straight away:

```toml
[[relays]]
mount = "/remote.mp3"
upstreams = [
  { url = "https://primary.example/live" },
  { url = "https://backup.example/live" },
]
```

How failover works:

1. The first entry is the **primary**. A failure moves to the next entry immediately.
2. After the last entry fails, Quikcast waits (1 second, doubling up to 60) and starts again from the primary.
3. A working backup stays in use until it fails. There is no automatic return to the primary.
4. Each switch is a new stream generation. Listeners reconnect to it and see the new source's audio format.

You can list up to 8 upstreams.

## Upstreams that need a password

If the origin requires a login, give a username and a password file. Relay passwords can be shorter than local ones, since they must match whatever the origin gave you.

```toml
[[relays]]
mount = "/remote.mp3"
username = "partner"
secret_file = "secrets/partner-password"
upstreams = [
  { url = "https://partner.example/live" },
  { url = "https://mirror.example/live", username = "other", secret_file = "secrets/mirror-password" },
]
```

The top-level `username` and `secret_file` are the default for every upstream that does not set its own. Credentials are never sent to a different host than the one you configured, even across redirects.

## Redirects

Many stream URLs redirect to a CDN. Allow Quikcast to follow them with `max_redirects` (0 to 8, default 0):

```toml
[[relays]]
mount = "/boxradio.mp3"
url = "https://stream.example/abc123"
max_redirects = 3
```

## Control a relay while running

Relays are managed through the [management API](/reference/management-api) (you need `[management]` enabled):

| Action | Request |
|---|---|
| See all relays | `GET /api/relays` |
| See one relay | `GET /api/relays/radio.mp3` |
| Reconnect (starts at the primary) | `POST /api/relays/radio.mp3` |
| Stop and stop retrying | `DELETE /api/relays/radio.mp3` |

Set `enabled = false` on a relay to have it start stopped.

## Things worth knowing

- **HTTPS upstreams are always verified** against the public certificate authorities. There is no switch to disable verification, add a private CA or use client certificates.
- **Only HTTP and HTTPS upstreams** that return a normal `200` audio response are supported. HLS playlists are not relay sources.
- **Native FLAC** (`audio/flac`) upstreams are not supported by relays. Use another format.
- **Never relay a stream to itself.** Quikcast rejects obvious loops with its own address, but it cannot see loops that pass through a proxy. Keep your topology a tree.
- **Timeouts and backoff** are tunable per relay. See the [configuration reference](/reference/configuration#relays).
