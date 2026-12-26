# Icecast-compatible admin API

Control panels and monitoring tools built for Icecast read listener counts and listener IPs from Icecast's admin API. Quikcast serves the same API, so it can take Icecast's place as a remote server without losing those numbers.

## Turn it on

Add a credential for the client. The password must be at least 16 characters.

```toml
[icecast_admin]
username = "admin"
password_file = "secrets/icecast-admin"
```

Reload the configuration (send `SIGHUP`, see the [CLI reference](/reference/cli)) and check it:

```sh
curl -u "admin:$(cat secrets/icecast-admin)" \
  "http://127.0.0.1:8000/admin/listclients?mount=/radio.mp3"
```

## What is served

| Path | Use |
|---|---|
| `/admin/stats` | Totals and per-mount listeners, artist, title, bitrate, listen URL |
| `/admin/listmounts` | Live mounts and listener counts |
| `/admin/listclients?mount=…` | Each listener's IP, user agent, seconds connected and ID |
| `/admin/killclient?mount=…&id=…` | Disconnects one listener |
| `/admin/killsource?mount=…` | Disconnects the encoder or relay feeding a mount |
| `/admin/moveclients?mount=…&destination=…` | [Moves a mount's listeners](#move-listeners) to another live mount |
| `/admin/fallbacks?mount=…&fallback=…` | [Changes a mount's backup stream](#change-a-backup-stream) |
| `/status-json.xsl` | Public JSON status with no login. Clients use it as a fallback when `/admin/stats` fails |

Listener IDs are numbers, as in Icecast. A title written "Artist - Title" is reported as separate artist and title. Behind a proxy, set up [`[trusted_proxies]`](/reference/configuration#trusted-proxies) so the IPs reported are the real listeners', not the proxy's.

## Move listeners

```sh
curl -u "admin:$(cat secrets/icecast-admin)" \
  "http://127.0.0.1:8000/admin/moveclients?mount=/radio.mp3&destination=/event.mp3"
```

Listeners stay connected and switch at the next frame of audio. They then follow the destination's own backup stream, and stay there even while the original mount is still live.

- The destination must have a source, and both streams must be the same format.
- Only **MP3 and AAC (ADTS)** listeners can be moved. Ogg and FLAC cannot change stream without reconnecting.
- A listener stays where it is if the destination is full.
- A listener whose stream changed its audio settings part-way through, such as from stereo to joint stereo, can no longer be moved. The reply says how many must reconnect, and reports failure if that is all of them.
- The reply means the move was accepted. Check the listener list to see it happen.

Use the same sample rate and channels on both streams, or some players will stutter at the switch. The destination's [access rules](/guide/access-control) and signed links are not rechecked for listeners you move.

## Change a backup stream

```sh
curl -u "admin:$(cat secrets/icecast-admin)" \
  "http://127.0.0.1:8000/admin/fallbacks?mount=/radio.mp3&fallback=/backup.mp3"
```

This sets the mount's [`fallback`](/guide/fallback), including for MP3 and AAC listeners already connected. An empty `fallback=` removes it. Both mounts must be listed in the configuration.

::: warning Not saved
The change lasts until the next reload or restart, when the configuration file applies again. Set `fallback` in the file to keep it.
:::

## Point a client at it

Many Icecast clients log in as the user `admin` with no way to change it, so leave `username` at its default. The password a client sends must match the `[icecast_admin]` password. Because Quikcast requires at least 16 characters, an old short Icecast password will not work; set a new one in the client too.

1. Create the mount in `quikcast.toml` with the source password your encoder or panel will use.
2. In the client, add a remote Icecast server with Quikcast's host and port, the mount, and the admin user and password above.
3. Check that listener counts and the listener list appear.

## Security

`/admin/listclients` exposes listener IP addresses, and the same credential can disconnect sources, move listeners and change backup streams, so treat it as sensitive. `/status-json.xsl` is public and shows only counts and titles; use `hide_listener_count` on a mount, or under `[ui]` for all mounts, to report 0. The routes share the public port, as they do in Icecast. If Quikcast is on the internet, have your proxy or firewall allow `/admin/` only from the client's address. Failed logins from one address are throttled with `429`.

## Not supported

Icecast's web admin pages and `/admin/manageauth` are not implemented. Use the [operator console](/guide/operator-console) or the [management API](/reference/management-api).
