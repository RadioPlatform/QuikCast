# Use Quikcast with AzuraCast

AzuraCast can manage a **remote Icecast server**: it sends the audio, then polls the server's admin API for listener counts and listener IPs. Quikcast speaks the parts of that API a panel needs, so it can take Icecast's place without losing those numbers.

## Turn it on

Add a credential for the panel. It must be at least 16 characters.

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
| `/admin/stats` | Totals and per-mount listeners, title, bitrate, listen URL |
| `/admin/listmounts` | Live mounts and listener counts |
| `/admin/listclients?mount=…` | Each listener's IP, user agent, seconds connected and ID |
| `/admin/killclient?mount=…&id=…` | Disconnects one listener |
| `/status-json.xsl` | Public JSON status, which AzuraCast falls back to when `/admin/stats` fails. Needs no login |

Listener IDs are numbers, as in Icecast. A title written "Artist - Title" is reported as separate artist and title. Behind a proxy, set up [`[trusted_proxies]`](/reference/configuration#trusted-proxies) so the IPs reported are the real listeners', not the proxy's.

## Point AzuraCast at it

AzuraCast always logs in as the user `admin`, so leave `username` at its default. Its password field is the `[icecast_admin]` password, which Quikcast requires to be at least 16 characters; an old short Icecast password will not work.

1. Create the station's mount in `quikcast.toml` with the source password AzuraCast will use.
2. In AzuraCast, set the station's broadcasting software to a **remote relay / remote Icecast** and enter Quikcast's host and port, the mount, and the admin user and password above.
3. Start the station and open its listeners report.

## Security

`/admin/listclients` exposes listener IP addresses, so treat the credential as sensitive. `/status-json.xsl` is public and shows only counts and titles; use `hide_listener_count` on a mount to report 0. The routes share the public port, as they do in Icecast. If Quikcast is on the internet, have your proxy or firewall allow `/admin/` only from AzuraCast's address. Failed logins from one address are throttled with `429`.

## Not supported

`/admin/moveclients`, `/admin/fallbacks` and the per-mount web admin pages are not implemented. Manage mounts in the config file or the [management API](/reference/management-api).
