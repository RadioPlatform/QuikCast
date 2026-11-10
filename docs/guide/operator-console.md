# Operator console

Quikcast includes a web console for watching your station and taking quick actions. It is built into the program, so enabling it is a config change, not an install. It is off by default.

## Turn it on

```toml
[ui]
enabled = true
mode = "private"
username = "admin"
password_file = "secrets/ui-password"
```

Create the password file with something strong. It needs at least 15 characters; very simple passwords are refused.

```sh
openssl rand -base64 24 > secrets/ui-password
```

Check and start as usual, then open `/console` on either address:

- `http://127.0.0.1:9090/console` (the private admin address, which is the safest place to use it)
- `https://your-server/console` (the public address, if you have HTTPS)

::: warning Use HTTPS if the console is reachable from the internet
Sign-in cookies are marked `Secure` by default, so browsers only send them over HTTPS. On the localhost admin address that is fine. For throwaway testing over plain HTTP elsewhere, set `secure_cookie = false`.
:::

![The console Overview page: live sources, listeners, relays, what is on air, and a listener chart](/images/console-overview.png)

## What you can see and do

**Overview** shows the server at a glance:

- Live sources, listeners, relays and HLS streams. A notice appears at the top only when the server is not accepting connections (draining) or shutting down; the normal state shows nothing.
- **On air**: every live mount with its current track title and listener count.
- **Listeners**: a chart of the last hour, 6 hours or 24 hours, with the 24-hour peak, new listeners and an estimate of unique listeners. The numbers come from the same in-memory [listener history](/guide/monitoring#listener-history) as the API, so they reset when Quikcast restarts.

![The Mounts page, with state, now playing, listeners and traffic for each stream](/images/console-mounts.png)

**Mounts** lists every stream with its status, **now playing** title, listener count, traffic and fallback. Each row has **Copy URL** and **Play** buttons. Open a mount for its detail page:

- **Now playing**: the track title and the station's name, as the encoder sent them.
- **Listen**: the stream address, a **Copy URL** button and a **Play** button.
- A **listener chart** for that mount alone.
- Source, delivery and capacity details, and a **Disconnect source** action.

![A mount detail page with now playing, the listen address, a listener chart and source details](/images/console-mount-detail.png)

![The Relays page, showing each relay's state, origin and failures, with a Reconnect relay action](/images/console-relays.png)

**Relays**, **HLS** and **Listeners** show the state of those parts and who is connected, 100 listeners at a time. **System** shows server details and the **Stop accepting connections** action. That action is also called [draining](/guide/production#restarting-without-dropping-listeners): it is one-way, and the server accepts connections again only after a restart.

Actions (each asks for confirmation): disconnect a source, disconnect one listener, reconnect a relay, and stop the server accepting connections. Configuration changes, passwords and HLS publishing are not in the console on purpose.

The page refreshes every three seconds while it is visible. Your choices (time range, theme, filters) stay put when it does.

### Test-play a stream

**Play** opens a small player bar at the bottom of the console, so you can check that a stream really works without leaving the page. The bar keeps playing while you move between pages; press **Stop** to close it.

- The audio comes straight from your public listener to your browser. The browser must be able to play the format (Ogg and FLAC support varies; MP3 and AAC are safest).
- Your own browser counts as a listener, so it appears in the listener lists and counts, and your [access rules](/guide/access-control) apply to it.
- Streams protected by [signed links](/guide/signed-urls) cannot be played this way (the console does not hold your signing key), and a mount with no source (and no fallback) has nothing to play. The button is disabled and its tooltip says why.

### Copy the right address

The console works out the public address from the page you are viewing and the port in `listen`. Behind a reverse proxy, a CDN or a different domain that guess is wrong, so tell it the real address:

```toml
[ui]
public_url = "https://radio.example.com"
```

### Behind a path prefix

If a trusted reverse proxy serves the console under a sub-path and strips it (for example `/28000/console` forwarded as `/console`), it should send `X-Forwarded-Prefix: /28000`. See [HTTPS and proxies](/guide/https-and-proxies). The header is only honoured from addresses in `[trusted_proxies]`.

### Light and dark theme

The **theme** menu above Sign out (and in the corner of the public status page) switches between System, Light and Dark. System follows your operating system. The choice is remembered in your browser, and the sign-in and public status pages follow it too.

## Public status page

Want a small "is the station live?" page that anyone can see? Use public mode. The page is served at the root of the server (`/`):

```toml
[ui]
enabled = true
mode = "public"
public_mounts = ["/radio.mp3"]
```

![The public status page: one row per public stream, with its codec and how many people are listening, and offline streams muted](/images/public-status.png)

It lists only the mounts you name in `public_mounts`: a live stream with its codec and listener count, and an offline one shown muted and marked Offline. A notice appears at the top only if the server is draining or shutting down. Everything else stays hidden: no IP addresses, no settings, no controls, and no login. A mount that is listed but offline still appears (as offline), so only list mounts you are happy to disclose.

Live streams show their codec and, when the encoder announces it, the bitrate. Each has a **Play** button that turns into **Stop** while it plays. It uses a single audio element and there is no player bar, so a visitor can listen to one stream at a time. The links it plays come from [`public_url`](/reference/configuration#public_url) when set, otherwise from the address the page was opened on and the listening port.

`/console/status` returns the server state, uptime, listener count and the same stream list as JSON in every mode, without signing in, plus `public_url`, `listen_port` and `tls` (where listeners reach the streams). This is useful for a status widget on your website.

### Status page and console together

To serve the public page and keep the sign-in console, use `mode = "both"`. The status page is at `/` and the console stays at `/console`:

```toml
[ui]
enabled = true
mode = "both"
username = "admin"
password_file = "secrets/ui-password"
public_mounts = ["/radio.mp3"]
```

Everyone can see `/`. Only people who sign in can use `/console`. The console used to be at `/ui`; that address, and anything below it, now redirects to `/console`, so old bookmarks and status widgets keep working.

## Sign-in protection

- One operator account, separate from the encoder and management credentials.
- Sessions last one hour by default (change it with [`session_duration`](/reference/configuration#session-duration)), counted from sign-in, and are kept in memory. Restarting signs everyone out.
- Five attempts per second per address, with protection against brute-force bursts.
- Changing the password, username or mode invalidates existing sessions after the next reload.

## Update and reload

Console settings reload with the rest of the config (`kill -HUP`). Updating the console itself means installing a newer Quikcast, since it is part of the binary.
