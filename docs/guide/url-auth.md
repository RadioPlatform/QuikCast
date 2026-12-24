# Ask your application (URL authentication)

Quikcast can ask **your own application** about every listener before letting them in, the way Icecast's URL authentication does. Use it when the answer must be decided at the moment of connection, for example to allow one stream per account. If an expiring link is enough, [signed links](/guide/signed-urls) are simpler and keep working when your application is down.

It uses Icecast's field and header names, so a script written for Icecast's `listener_add` works unchanged.

## Turn it on

```toml
[[mounts]]
path = "/members.mp3"
secret_file = "secrets/members-source"

[mounts.listener_auth]
type = "url"
listener_add = "https://example.com/auth"
listener_remove = "https://example.com/auth"
```

A player then connects with whatever your application expects, such as `/members.mp3?token=abc` or an HTTP Basic user name and password.

## What your application receives

Before any audio is sent, Quikcast makes a form-encoded `POST`:

| Field | Value |
|---|---|
| `action` | `listener_add` |
| `client` | A number for this listener, the same as their `ID` in `/admin/listclients` |
| `mount` | The mount path and query, such as `/members.mp3?token=abc` |
| `user`, `pass` | The HTTP Basic credentials the player sent, or empty |
| `ip` | The listener's address, after [`[trusted_proxies]`](/reference/configuration#trusted-proxies) |
| `agent` | The player's `User-Agent` |
| `server`, `port` | The host name the player used, and the port Quikcast listens on |

## What it answers

The response needs a `2xx` status **and** the admitting header.

| Response header | Effect |
|---|---|
| `icecast-auth-user: 1` | The listener is admitted |
| `icecast-auth-timelimit: 3600` | Disconnect them after this many seconds. A value too large to count is no limit |
| `icecast-auth-message: …` | A reason for refusing, written to the debug log |

```js
import { createServer } from 'node:http'

createServer((req, res) => {
  let body = ''
  req.on('data', chunk => (body += chunk))
  req.on('end', () => {
    const fields = new URLSearchParams(body)
    const mount = new URL(fields.get('mount') ?? '/', 'http://localhost')

    if (fields.get('action') === 'listener_add' && mount.searchParams.get('token') === 'abc') {
      res.setHeader('icecast-auth-user', '1')
    }
    res.end()
  })
}).listen(3000, '127.0.0.1')
```

| Outcome | What the player gets |
|---|---|
| Admitted | The stream |
| Answered without `icecast-auth-user: 1` | `401` with a Basic challenge |
| No answer in `timeout_ms`, an error status, or `max_pending` checks already waiting | `503` |

## When a listener leaves

If `listener_remove` is set, Quikcast posts `action=listener_remove` with the same `server`, `port`, `client`, `mount`, `user` and `pass`, plus `duration` in seconds.

Treat it as best effort. A notice can be lost if your application is down or Quikcast stops, and it is not retried, so let your own records expire too. While your application is slow or down, notices wait in memory up to 16 MiB in total, enough for tens of thousands of listeners. After that new ones are discarded, with a warning in the log. It can also arrive for a `client` you never admitted, when a player gave up while you were still answering.

## Prove the call is from Quikcast

Give Quikcast a user name and password, and have your application check them:

```toml
[mounts.listener_auth]
type = "url"
listener_add = "https://example.com/auth"
username = "quikcast"
secret_file = "secrets/auth-callback"
```

They are sent as HTTP Basic. Use `https://` unless the application is on the same machine or a private network, because the request also carries your listeners' passwords.

## Good to know

- [Access rules](/guide/access-control) and bans are checked first, so blocked visitors never reach your application.
- It protects mounts listed in the configuration. HLS and DASH use [signed links](/guide/signed-urls#hls-streams).
- `HEAD` requests and `.m3u`, `.pls` or `.xspf` playlists do not call your application. Playlists keep the query, so the stream request inside them does.
- Listeners moved with [`/admin/moveclients`](/guide/icecast-api#move-listeners) are not checked again.
- A mount that uses it is not shared with [replicas](/guide/replicas).
- Refusals are counted in `listener_url_auth_denied_total`.

Every key is described under [`[mounts.listener_auth]`](/reference/configuration#mounts-listener-auth).
