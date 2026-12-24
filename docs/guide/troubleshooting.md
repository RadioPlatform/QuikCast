# Troubleshooting

Find your symptom, then apply the fix.

::: tip Always run the checker first
```sh
quikcast --config quikcast.toml --check
```
It reports the exact setting and file at fault, for example `mounts[1].fallback: unknown fallback mount "/backup"`, without starting the server. Secrets are never printed.
:::

## The server will not start

| Message or symptom | What to do |
|---|---|
| `failed to deserialize configuration ... (schema)` with a line number | A setting is misspelled or has the wrong type (for example text where a number is expected). Fix the line shown. |
| `secret_file: failed to read ...` | The path is wrong or unreadable. Paths are relative to the **config file**, not your current folder. |
| `... exactly one of secret or secret_file` | Set one, not both and not neither. |
| `Address already in use` | Another program (maybe a second Quikcast) uses that port. Stop it or change `listen`. |
| `admin_listen` rejected | Use a loopback address such as `127.0.0.1:9090`, or turn on [remote management](/reference/configuration#remote-management). |
| `retained audio budget cannot cover admission reservations` | Your listener limits need more memory than the budget; the message says how much. Lower `max_listeners` or raise `retained_audio_budget`. See [Capacity and limits](/reference/limits). |
| `logging stdout must be a pipe, socket, terminal...` | You redirected output straight to a file. Use `\| tee file.log`, systemd or Docker. |
| `relay ... requires a unique configured local mount` | A `[[relays]]` `mount` must match a `[[mounts]]` `path` exactly. |
| `ip_allow_file ... contains no rules` | An allow list file with no rules would admit everyone. Add an entry, or remove the setting. |

## My encoder cannot connect

| Error | Cause |
|---|---|
| `401 Unauthorized` | Wrong username or password. The default username is `source`. Check for a newline or quotes in the secret file. |
| `403 Forbidden` | The mount has `source_access` rules and the encoder's address is not allowed. Behind a proxy, check `trusted_proxies`. |
| `404 Not Found` | The mount is not defined in `quikcast.toml`, or the path differs from the configured one. Paths are case-sensitive. |
| `409 Conflict` | Another encoder already owns the mount, or a relay does. |
| `415 Unsupported Media Type` | The encoder's content type is not one of the [supported formats](/guide/mounts#supported-formats) (`audio/mpeg`, `audio/aac`, `audio/ogg`, `audio/flac`). |
| `429 Too Many Requests` | Ten wrong passwords in a minute from this address. Correct the password and wait up to a minute. See [Failed logins](/guide/connect-encoder#failed-logins). |
| Connection refused or timeout | Wrong host or port. `listen = "127.0.0.1:8000"` only accepts connections from the same machine. |
| Works directly but not through a proxy | See [Encoders and proxies](/guide/https-and-proxies#encoders-and-proxies). |

## Listeners cannot play

| Symptom | Cause and fix |
|---|---|
| `404` for the stream | No source is connected to the mount (or the path is misspelled). Start your encoder, or keep listeners connected with [silence](/guide/silence) or a [backup stream](/guide/fallback). |
| `403 Forbidden` | An [access rule](/guide/access-control) or a [signed-link check](/guide/signed-urls) refused the request. The response does not say which. Turn on `quikcast=debug` logging to see the reason. |
| `403` only from your own computer | Testing from `127.0.0.1` against a country allow list: private addresses have no country and fail an allow list. |
| `503` | The server has stopped accepting connections (draining) or is full. Check `max_listeners` and `listeners_per_mount`, and `/api/server`. |
| Stream stops after a while | Listeners who cannot keep up are disconnected. Check `slow_consumers_total`. A slow connection or an underpowered proxy is the usual cause. |
| Works in VLC, not in the browser | The browser may not support the codec (Ogg and FLAC support varies). Try MP3 or AAC, or [HLS](/guide/hls). |
| Everyone shows the same country or IP | You are behind a proxy. Configure [`trusted_proxies`](/guide/https-and-proxies#real-listener-addresses). |

## Relays

| Symptom | What to check |
|---|---|
| Relay keeps reconnecting | `GET /api/relays/<mount>` shows the last error, status and next retry. Typical causes: wrong URL, bad credentials, an upstream format Quikcast does not accept, or a certificate problem. |
| `destination_not_allowed` | A public upstream redirected the relay (or an HLS playlist referenced a segment) to a private or local address, which is refused for safety. Fix the upstream, or point the relay at that address directly if it is yours. |
| Redirect error | The upstream redirects. Set `max_redirects`. HLS relays usually need `max_redirects = 3`, because segments are redirected to a CDN. |
| HLS relay is choppy, skips, or reconnects often | HLS relays are experimental. Try `hls_variant = "lowest"`, set `max_redirects = 3`, or use the station's Icecast/SHOUTcast URL instead. |
| `unsupported_or_invalid_media` on an HLS upstream | The playlist is encrypted, uses byte ranges, carries video only, or holds FLAC/ALAC in MP4. Only AAC and MP3 audio is relayed. |
| HLS relay reconnects every few seconds | The playlist has ended (`#EXT-X-ENDLIST`), so it is not a live stream. |
| Stopped relay won't start | Editing `enabled` only takes effect after a reload (`kill -HUP`). Use `POST /api/relays/<mount>` to start it now. |

## HLS

| Symptom | What to check |
|---|---|
| `404` on the playlist | Both **registration and publication** are needed. After a restart everything is gone until your producer publishes again. |
| Browser blocked it | CORS. `cors_origin` must be the page's exact origin: scheme, host and port, with no trailing slash. |
| Upload `401` | The HLS username or password is wrong, or you used a mount password (they must differ). |
| Upload `409` | A stale generation or revision, a duplicate segment, or a window that skips ahead. Re-read the stream state, then continue. |
| Upload `503` | HLS memory or upload slots are full. Raise `allocation_budget`, or publish a shorter window. |
| Download `503` from a `directory` | Slow clients are holding more different files than `allocation_budget` allows. Raise it, or put a CDN in front. |

## Console and status page

| Symptom | What to check |
|---|---|
| `404` at `/console` | `[ui] enabled` is `false`, or `mode = "public"`, which has no console. |
| `404` at `/` | The status page needs `mode = "public"` or `"both"`. |
| `/ui` sends me to `/console` | The console moved. Update bookmarks and proxy rules. |
| Signed in, then immediately signed out | The cookie is `Secure` and you are on plain HTTP. Use HTTPS, or set `secure_cookie = false` for testing. |
| Play does nothing | The format may be unsupported by your browser, the mount has no source, or it uses signed links. The play icon's tooltip says why. |

## Reload problems

| Symptom | What to check |
|---|---|
| Nothing changed after `kill -HUP` | Read the logs: a rejected reload says why and keeps the old config. Also check you edited the file Quikcast was started with. |
| "restart required" | You changed something that needs a restart: addresses, limits, a mount's `listener_limit` or enabling TLS. |

## Still stuck?

1. Raise logging: `QUIKCAST_LOG=quikcast=debug quikcast --config quikcast.toml`.
2. Look at `/api/stats` and `/api/mounts` for what Quikcast believes is happening.
3. Email <security@streamafrica.net> with your Quikcast version (`quikcast --version`), the **redacted** config, and the relevant log lines. Never paste passwords or tokens.

## Report a security problem

Email <security@streamafrica.net>, not a public issue or forum. Say which version you run and how, what you did, what you expected and what happened. Do not include passwords, tokens or listener data.
