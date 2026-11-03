# Primary and replica servers

Run more than one Quikcast server and let the others copy the first one's streams on their own. The **primary** is the server your encoders connect to. A **replica** asks the primary which streams it has and relays each one, so listeners can connect to whichever server is closest, and you can add capacity by starting another replica.

```mermaid
flowchart LR
  E["Encoders"] --> P["Primary<br/>radio.example.com"]
  P -->|"stream list + audio"| R1["Replica<br/>eu.example.com"]
  P -->|"stream list + audio"| R2["Replica<br/>us.example.com"]
  R1 --> L1["Listeners"]
  R2 --> L2["Listeners"]
```

This is the same idea as Icecast's master and slave servers. Quikcast calls the roles **primary** and **replica**.

You do not need this to relay one or two known streams. For that, use a [relay](/guide/relays). Use a replica when you want a server to follow *every* stream of another one, including streams added later, without editing its config each time.

## 1. Set up the primary

Add a `[primary]` section to the primary's config. It protects the stream list with a password that only your replicas know:

```toml
[primary]
username = "replica"
secret_file = "secrets/replica-password"
```

Make the password at least 16 characters, like a mount password:

```sh
openssl rand -base64 24 > secrets/replica-password
```

That is the whole change. The primary now answers `GET /api/streams` on its public address, but only to someone who signs in with that password.

By default the primary shares every mount that anyone can listen to. It leaves out:

- mounts protected by [signed links](/guide/signed-urls), because a replica could not play them
- mounts that are themselves copies made by a replica, so two servers can never copy each other in a loop

To share only some streams, name them:

```toml
[primary]
secret_file = "secrets/replica-password"
share = ["/radio.mp3", "/jazz.mp3"]
```

## 2. Set up a replica

On the other server, add a `[replica]` section with the primary's address and the same password:

```toml
[replica]
primary = "https://radio.example.com"
username = "replica"
secret_file = "secrets/primary-password"
```

The replica needs no `[[mounts]]` of its own. Start it and, within a few seconds, every stream on the primary appears on the replica at the **same path**: listeners who used `https://radio.example.com/radio.mp3` can use `https://eu.example.com/radio.mp3`.

`primary` is the address of the server only: no path. The replica reads the primary's list of streams over the primary's normal public address, and uses the same address to relay each stream's audio.

## How it behaves

- **Streams follow the primary.** The replica checks the list every `refresh_secs` (30 by default). A new stream gets a mount and a relay. A stream that leaves the list is removed, and its listeners are disconnected.
- **Relays connect on demand.** By default a replica connects to the primary for a stream only while someone is listening to it there, then disconnects after a while. A replica that carries 40 streams does not hold 40 connections open all day. The first listener of a quiet stream waits a moment for it to connect. See [on-demand relays](/guide/relays#connect-only-when-someone-listens). Set `on_demand = false` to keep every relay connected.
- **A primary that goes down does not take the replica down.** If the list cannot be read, the replica keeps the streams it has and logs a warning once. It carries on when the primary returns.
- **Your own mounts win.** If the replica already has a `[[mounts]]` entry with the same path, that mount is left alone and the primary's stream with that path is not copied.
- **Everything is visible as normal relays.** Replicated streams show up under Relays and Mounts in the [console](/guide/operator-console) and in the management API like any other relay. Stopping one with **Reconnect relay** or the API works as usual.
- **Listeners count on the replica.** A replica's listeners connect to the replica. The primary sees one connection per stream, not one per listener, so the primary's load stays flat as you add replicas.

## Limits and sizing

| Setting | Default | Meaning |
|---|---|---|
| `refresh_secs` | `30` | How often the stream list is checked (5 to 3600). |
| `on_demand` | `true` | Connect to the primary only while someone listens. |
| `max_streams` | `16` | The most streams to copy (1 to 48). |
| `only` | all | Copy only these paths, for example `["/radio.mp3"]`. |

Every copied stream is one mount and one relay on the replica, so the usual limits apply: at most 64 mounts and 64 relays in total, and [`limits.relay_allocation_budget`](/reference/configuration#relay-allocation-budget) must have room for the relays (2 MiB each, 32 MiB by default, which is enough for 16). If the primary has more streams than fit, the replica copies the first ones in alphabetical order and logs a warning. Raise `max_streams` and the budget together if you need more.

## Security

- The stream list needs the replica password. Without it the primary answers `401`. The password is a separate secret from encoder, management and console passwords.
- Use HTTPS between the servers. A replica verifies the primary's certificate, and the password is only sent to the primary's own address.
- Streams are relayed over the primary's public listener, so the primary's [access rules](/guide/access-control) apply to the replica like any other listener. If you restrict listeners by IP or country, allow your replicas' addresses.

## Check that it works

On the replica, list the discovered streams:

```sh
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:9090/api/relays
```

Replicated streams appear as relays whose origin is the primary. If nothing appears, look at the replica's log:

| Log line | Meaning |
|---|---|
| `the primary rejected the replica username or password` | The `username` or password does not match the primary's `[primary]` section. |
| `the primary has no [primary] section` | The primary answered `404`. Add `[primary]` there and reload it. |
| `could not reach the primary` | The address, port or TLS is wrong, or a firewall is in the way. |

::: info A replica needs its config file
A replica applies stream changes by reloading its configuration file, so it must be started with `--config` (or `QUIKCAST_CONFIG`), as in every normal setup.
:::
