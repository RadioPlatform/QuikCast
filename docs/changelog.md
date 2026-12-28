# Changelog

What changed in each release of Quikcast. Install or update with the [install script](/guide/installation) or `qc update`.

## Unreleased

- **The status page names your stations.** Each live stream leads with the station name and current title the encoder sends, so these are now public wherever the mount is shown. Stream and playlist links are under **Open in player**. See [Public status page](/guide/operator-console).
- **Console fixes.** Charts fill their width while history is short, hovering a menu item no longer looks like selecting it, the phone menu fits, listeners' players have readable names, and empty audio details are left out.
- **One setting hides every listener count.** `[ui] hide_listener_count = true` keeps all per-mount counts, including encoder-created mounts, and the server-wide total off the public status page and `/status-json.xsl`. See [`hide_listener_count`](/reference/configuration#ui-hide-listener-count).

## 0.4.6 (2026-12-25)

- **`max_connections` can go up to 500,000.** The ceiling was 100,000. The default is still 12,000. High values need a higher open-file limit and, for more listeners, a larger `retained_audio_budget`. See [`max_connections`](/reference/configuration#max-connections).

## 0.4.5 (2026-12-25)

- **Redesigned console, sign-in and status page.** The overview now leads with what needs attention, such as a relay that cannot reach its origin, and shows each stream's last hour beside it. Mounts can be sorted and filtered by state, relay errors are in plain words, and every page and mount has its own address to bookmark. If the server stops answering, the last figures stay up, marked with their time. See [Operator console](/guide/operator-console).
- **Console files are cached.** Browsers keep the console's script, style and fonts and only check whether they changed, instead of downloading them on every visit.
- **Password guessing on encoder logins and title updates is limited.** After 10 wrong passwords in a minute, an address gets `429` with `Retry-After`, as the admin API already did. This includes guessing the `[icecast_admin]` password through `/admin/metadata`, which had no limit. If encoders connect through a proxy, set [`trusted_proxies`](/reference/configuration#trusted-proxies) so they are counted separately. See [Failed logins](/guide/connect-encoder#failed-logins).
- **The console sign-in limit counts IPv6 clients by /64 network**, so changing address within one network no longer gives more attempts.
- **Directory HLS uses less memory.** A file is held once however many clients are downloading it, and files being sent are limited to `allocation_budget` in total. Before, every slow client held a copy of its own.
- **Very large `icecast-auth-timelimit` values work.** A value too large for the clock, which some applications send for "no limit", dropped the listener. It is now no limit.
- **`listener_remove` notices are bounded.** Up to 16 MiB of them wait while your application is slow or down; more are discarded with a warning.
- **`/admin/moveclients` says when listeners cannot be moved.** It reported success for listeners whose audio settings had changed part-way through, which then never moved.
- **Signed DASH manifests with a comment inside `BaseURL` are refused.** A comment could hide an address on another host, which then received the signature.
- **Lower CPU use per listener** when following MP3 and AAC frames.
- **The installer checks `qc`.** It is installed only if it matches the checksum in the install script.

## 0.4.4 (2026-12-23)

- **URL listener authentication.** A mount can ask your application about each listener, using Icecast's `listener_add` and `listener_remove` fields and `icecast-auth-user` header. See [Ask your application](/guide/url-auth).
- **More of the Icecast admin API.** `/admin/killsource`, `/admin/moveclients` and `/admin/fallbacks` now work, so control panels can disconnect a source, move listeners between mounts and change a backup stream. They need [`[icecast_admin]`](/reference/configuration#icecast-admin), whose credential can now change streams as well as read them. See [Icecast-compatible admin API](/guide/icecast-api).
- **Signed links for directory DASH.** A manifest your muxer writes to a `[adaptive] directory` now works with signed links, where it used to answer `404`. It must use `SegmentTemplate` or `SegmentList` with relative addresses. See [Protect a stream](/guide/dash#protect-a-stream).
- **Safer signed playlists from a directory.** Playlists with Windows line endings or with addresses that already had a `?query` got broken links. Addresses on another host no longer receive the signature.

## 0.4.3 (2026-12-16)

- **`[hls]` is now `[adaptive]`.** The table that turns on HLS also serves MPEG-DASH, so it has a name that says so. Both formats are on by default; set `hls = false` or `dash = false` to serve only one (not both). The old `[hls]` name still works and logs a warning, so existing configurations need no change; a file that has both tables is refused. Changing `hls` or `dash` needs a restart. URLs, the ingest API and the `hls_*` metrics keep their names. See [`[adaptive]`](/reference/configuration#adaptive).
- **Stable live DASH manifests.** `availabilityStartTime` moved forward on every refresh between uploads, which could make players drift or rebuffer. It now stays the same while a stream runs, and changes only after a discontinuity or a long gap. The manifest also stays identical, with the same `ETag`, until something new is published.

## 0.4.2 (2026-12-13)

- **Station defaults apply to listed mounts.** `[sources.defaults]` was used only for dynamic mounts. It now also fills in the name, description, genre, website and public flag for encoders on `[[mounts]]` that do not send them. An encoder's own values still win. If you set these for dynamic mounts, listed mounts now show them too. See [`[sources.defaults]`](/reference/configuration#sources-defaults).
- **Description and genre per mount.** `description` and `genre` on a `[[mounts]]` entry set them for that stream when the encoder sends none, ahead of `[sources.defaults]`. They apply on reload, from the next time an encoder connects. See [`description` and `genre`](/reference/configuration#station-details).
- **Non-ASCII station details show in status.** A name, description or genre with accents or curly quotes reached listeners but was missing from the management API and status pages.
- **MPEG-DASH for fragmented MP4 audio.** Streams with an fMP4 rendition (AAC or FLAC) are also served as DASH at `/hls/NAME/manifest.mpd`, built from the same segments HLS uses, so there is nothing new to configure or upload. The manifest is live while the stream runs and static once it ends. Signed links, `cors_origin`, `[access]` rules and the `hls_*` metrics apply as they do for HLS. In directory mode, `.mpd` files are now served as `application/dash+xml`. See [MPEG-DASH for audio](/guide/dash).

## 0.4.1 (2026-12-10)

- **Limit source bitrate.** `max_bitrate_kbps` under `[sources]` sets a default for every mount, and on a `[[mounts]]` entry it overrides that default for one mount (`0` is unlimited). An encoder that declares a higher bitrate is refused with `403`, and one that sends faster than the limit is disconnected with the new `bitrate_limit` reason. See [limiting source bitrate](/reference/configuration#limiting-source-bitrate).

## 0.4.0 (2026-12-02)

- **Listener events stream.** `GET /api/events` on the admin address is a Server-Sent Events feed of `listener.connected`, `listener.disconnected`, `listener.moved`, `source.connected` and `source.disconnected`, with the same listener `id` as `/api/listeners`. A control panel can react to changes instead of polling every few seconds. Reconnect with `?after=N` or `Last-Event-ID` to replay what you missed from a ring of the last 4,096 events; when that is not possible, such as after a restart or a slow reader, Quikcast sends `reset` and you list `/api/listeners` again. `/api/server` advertises the `listener-events` capability. See [Listener events](/reference/management-api#listener-events).
- **Keep listeners connected while a mount has no source.** With `[silence] enabled = true`, or `silence = true` on one mount, a mount without an encoder plays silence instead of dropping its listeners. They stay on the same connection and move to the live stream when an encoder returns, with no `409 Conflict` because silence is not a source. It copies the format of the last stream heard, so players hear no change, and a source that dies mid-frame has its last frame finished with zeros. Works for MP3 and AAC mounts, and after a backup stream's `fallback` chain is exhausted. Instead of silence a mount can loop an audio file of your own (`silence_file`, or `[silence] file` for every mount), such as a "be right back" message. Applies on reload. See [Keep listeners connected](/guide/silence).

## 0.3.9 (2026-11-27)

- **Custom HTTP response headers.** A top-level `[headers]` table adds headers to every response on the public listener, and `[mounts.headers]` adds them to one mount's listeners, replacing a global value of the same name. Use them for CORS on browser players, `X-Robots-Tag` and the like. Headers Quikcast must control, such as `Content-Type`, `Content-Length` and `Connection`, are refused. Both apply on reload. See [`[headers]`](/reference/configuration#headers).

## 0.3.8 (2026-11-26)

- **Titles with `;` no longer leave a stale song.** A metadata update whose title contained `;` was rejected with `400 Bad Request`, so listeners kept seeing the previous track until a title without one arrived. AzuraCast joins several artists with `; `, as in `Aso; Khadisma - Little Windy`, so this happened often. As in icecast-kh, `;` is now accepted on `/admin/metadata`, `/admin/metadata.xsl` and `/api/metadata`, written raw or as `%3B`, in `song` or in `artist` and `title`, and served unchanged. Control characters and titles over 1,024 bytes are still rejected.
- **`';` in a title cannot cut it short.** Players read `';` as the end of `StreamTitle='...';`. When a title from a metadata update contains `';`, that `;` is served as `,`, so `Bustin'; Someone - Song` goes out as `Bustin', Someone - Song` instead of being cut or adding a false field. The update is still accepted.
- **Relayed titles containing `';` are kept.** A relay upstream that sends an unescaped `';` inside a title, such as `StreamTitle='a';b';`, had the whole block rejected and kept the old title. As in icecast-kh, the title now ends at the first `';` and the rest is skipped.

## 0.3.7 (2026-11-26)

- **Playlist links use `https://` behind an HTTPS proxy.** `.m3u`, `.pls` and `.xspf` files pointed at `http://` when a reverse proxy handled TLS. Quikcast now follows `X-Forwarded-Proto` from [`trusted_proxies`](/reference/configuration#trusted-proxies). With nginx, add `proxy_set_header X-Forwarded-Proto $scheme;`. See [Playlist links behind a proxy](/guide/https-and-proxies#playlist-links-behind-a-proxy).
- **Play works behind a reverse proxy domain.** Without `[ui] public_url`, a status page or console opened at a proxy's domain built stream links with the internal port, such as `http://radio.example.com:8000`. A page served by the public listener now uses the address it was opened at. A console on the admin address still adds the `listen` port.
- **Security: a crafted `X-Forwarded-For` could get around address rules.** Behind a trusted proxy that adds to the client's header, one bad entry, an extra header line, more than 16 entries or more than 1,024 bytes made Quikcast discard the whole header and use the proxy's own address. A visitor could use this to get past bans, IP, country and network rules, encoder `source_access` and per-address listener limits. Quikcast now reads the header from the right and stops at the first address it does not trust, so what the client sends cannot spoil it, and reads repeated header lines as one list. Visitors who were previously counted as the proxy now appear under their own address, so check any rule that relied on that. See [`trusted_proxies`](/reference/configuration#ips).
- **Exempt trusted clients from the failed-login limit.** `[management] throttle_exempt_ips` takes IP addresses and CIDR ranges that are never rate limited on the management API or the Icecast-compatible admin API, so a control panel that briefly sends an old token is not locked out. They still have to authenticate. It needs `allow_remote = true`, is empty by default and applies on reload. See [`throttle_exempt_ips`](/reference/configuration#throttle-exempt-ips).

## 0.3.6 (2026-11-25)

- **Load ASN, country and text lists in rules.** `load()` could only read IP addresses. Add `as:` to load networks, countries or text from a file or URL: `load("lists/asns.txt", as: "asn")`, `as: "country"`, or `as: "text"` for user agents and other strings used with `ua.has(list)`, `ua.starts(list)` and `ua in list`. Lists from URLs refresh, cache and shrink-check exactly like IP lists. Text lists hold up to 10,000 entries. See [List types](/reference/rules#list-types).
- **`load()` stays inside the rules folder.** A list file must now be in the rules file's folder or a sub-folder. A path such as `../lists.txt`, an absolute path elsewhere, or a symlink pointing out of the folder is refused when the rules load. Move such lists next to the rules file before updating.

## 0.3.5 (2026-11-24)

- **A Docker image you can pull.** Quikcast is now published to `ghcr.io/radioplatform/quikcast` for x86_64 and arm64 with every release. It runs as a non-root user. Use `latest` to follow stable releases, `0.3` for patch releases only, or an exact version such as `0.3.5` (or a digest) in production. Pre-releases only get their exact tag. See [Run with Docker](/guide/installation#docker) and [Deploy on Dokploy](/guide/dokploy).

## 0.3.4 (2026-11-24)

- **A rules language for access control.** Point `[access] rules_file` at a file of named rules written in a small, code-like language, for logic the TOML lists cannot express, such as "block curl, but not from home" or "this stream only from Ghana". Rules run top to bottom and the first match decides. They run after the TOML `[access]` rules, which keep working as before, and a `source { }` section guards encoders before the password check. A decision takes about half a microsecond. See [Write security rules](/guide/rules) and the [rules language reference](/reference/rules).

  ```rust
  let home = [GH, NG, KE]

  datacenters:   deny   when asn in [AS16509, AS14061]
  hotlink:       deny   when referer != "" && !referer.starts("https://myradio.com")
  hammering:     ban 1h when ip.rate(1m) > 30
  international: send "/international.mp3" when mount == "/radio.mp3" && country !in home
  ```

- **Rules can see more than the address.** Conditions read the IP, country and network (ASN), the player, `referer`, `host`, any header or query parameter, and whether the request is a stream, HLS or a playlist. They can also check how the visitor behaves (`ip.rate(1m)`, `ip.listeners`), how busy the server is (`mount.listeners`, `server.listeners`), and the time of day or weekday in a fixed `timezone`.
- **Rules can do more than refuse.** Besides `allow` and `deny`: `ban 6h` bans the address and disconnects its listeners, `send "/mount"` redirects the listener to another stream, `limit 2h` ends the session after a set time, and `log` records a hit without acting, so you can try a rule on real traffic first.
- **IP lists from files or URLs.** `load("lists/blocked.txt")` reads a list on every reload. `load("https://…", every: 1h)` downloads one in the background, never making a listener wait. It keeps the last good copy when a download fails or shrinks suspiciously (`max_drop`), only connects to public HTTPS addresses, and with `rules_cache_dir` survives restarts. Lists of up to a million entries are looked up in about 50 ns.
- **Tests that guard your rules.** `test` blocks in the same file run at startup, with `--check` and on every reload. A failing test, like any error in the file, stops startup or makes a reload keep the previous rules. Errors give the file, line and column.
- **See why a visitor was refused.** `quikcast --explain --ip … --ua … --mount …` prints every rule it reached and the decision. `GET /api/rules` shows hits for each rule and the state of each list, and new `rules_*` counters in `/metrics` count decisions, bans, redirects and list downloads. Listeners still only see a plain `403`.

## 0.3.3 (2026-11-19)

- **The mount limit is configurable.** `limits.max_mounts` replaces the fixed cap of 64 static mounts. The default stays 64 and it accepts up to 1,024; raise `retained_audio_budget` along with it. Replicas follow the same setting. See [Limits](/reference/limits).
- **Mounts can hide their listener count.** `hide_listener_count = true` keeps a mount's listener count off the public status page. When any mount sets it, the server-wide total is left off too, because it would reveal the hidden count.
- **Icecast-compatible admin API.** A new `[icecast_admin]` table serves `/admin/stats`, `/admin/listmounts`, `/admin/listclients` and `/admin/killclient` and a public `/status-json.xsl` on the streaming listener, so Icecast control panels and monitoring tools can use Quikcast as a remote Icecast server and still read listener counts, IPs and user agents. Off by default. See [Icecast-compatible admin API](/guide/icecast-api).

## 0.3.2 (2026-11-17)

- **Listener bans.** New runtime controls for dealing with abuse without a reload: `POST /api/bans` refuses an address or range for a set time and can disconnect its listeners; `POST /api/revocations` kills one leaked signed link without rotating the key; `listeners_per_ip` limits how many listeners one address may hold (globally or per mount, answered with `429`); and `asns_allow` and `asns_deny` block whole networks using a bundled ASN database, or one you supply with `asn_database`. Bans and revocations are held in memory and expire on their own. See [Limit who can listen](/guide/access-control) and the [management API](/reference/management-api#listener-bans-and-link-revocation).

- **Signed URLs can roll over keys and bind to an IP address.** `previous_secret_files` (up to four) keeps links signed with an older key working while you rotate, and `bind_ip = true` signs the listener's address too, so a shared link stops working elsewhere. Both are off by default and apply to mounts and HLS streams. See [Signed URLs](/guide/signed-urls#rotate-the-key).

## 0.3.1 (2026-11-15)

- **The public status page shows every mount by default, including encoder-created ones.** `[ui] public_mounts` now accepts `["*"]`, and when it is left out a `mode` of `"public"` or `"both"` behaves the same way, so streams that encoders create with `allow_dynamic_mounts` appear on the page while they are live. Before, only mounts named in `public_mounts` were shown and encoder-created mounts could not be named at all. A list of paths still limits the page, and `public_mounts = []` shows nothing. With `mode = "private"` nothing is shown unless you write `public_mounts` down. **If you run a public page with `public_mounts` omitted, it now lists all of your mounts; add `public_mounts = []` or a list to keep the old behaviour.**

## 0.3.0 (2026-11-13)

- **HE-AAC and HE-AACv2 are accepted.** HLS ingest takes `mp4a.40.5` and `mp4a.40.29` as well as `mp4a.40.2`, including fragmented MP4 whose sample entry shows the doubled SBR output rate, and HLS relays unwrap fragmented MP4 that declares HE-AAC or HE-AACv2. Encoders sending ADTS already worked.
- **Fallback and overflow move AAC listeners between any AAC configurations.** The mid-stream check no longer requires AAC-LC with matching profile, rate and channels; it needs only the same format, plus a whole ADTS frame to cut at. HE-AAC mounts can now fail back, and AAC-LC, HE-AAC and HE-AACv2 mounts can back each other up. MP3 is unchanged.

## 0.2.9 (2026-11-12)

- **HLS can be switched on or off by a reload.** Adding or removing the `[hls]` table now applies on SIGHUP instead of needing a restart. Removing it answers HLS requests with 404 straight away and releases ingested streams; adding it starts HLS. Capacity settings and `directory` still need a restart while HLS is on.

## 0.2.8 (2026-11-10)

- **Directory HLS listeners are counted everywhere.** They were only visible under the HLS page and `/api/hls/<name>/listeners`. They now add to the overview's Listeners total, appear in the Listeners page's dropdown as `HLS name`, and feed the listener history graph. HLS has no connection to count, so these are estimated from recent requests. `/api/stats` gains `active_hls_listeners`, which is already included in `active_listeners`.

## 0.2.7 (2026-11-10)

- **A redesigned console.** A dark sidebar, a System, Light or Dark theme menu, filled icons and flatter cards. Mounts get copy and play icons, and Play becomes Stop while that mount streams. The player bar is rebuilt for live audio, with Stop and Play instead of Pause, a volume meter and a title that follows track changes. Listeners get an **Info** button with their exact values, Relays show the last error, and the HLS page lists directory streams with their listener sessions.
- **The console moved to `/console`.** It was at `/ui`. Anything under `/ui`, including `/ui/status`, redirects to the same address under `/console`, so bookmarks and widgets keep working. `/console` is now a reserved mount path too. A proxy that strips a prefix should forward `/28000/console` as `/console`.
- **`[console]` is an alias of `[ui]`.** Either table name works in the config; use one per file.
- **Status page at `/`, and both at once.** `[ui] mode` accepts `"both"`: the public status page at `/` and the sign-in console at `/console`. `mode = "public"` now serves the status page at `/` instead of `/ui`.
- **Play and bitrate on the status page.** Live streams get a Play button that becomes Stop, show the bitrate the encoder announces, and the header shows the server version. `/console/status` also returns `public_url`, `listen_port` and `tls`, and each stream a `bitrate_kbps`.
- **"Stop accepting connections".** The console calls draining by what it does. The API and `/drain` endpoint are unchanged, and it is still one-way until a restart.
- **Smaller changes.** The generic 404 body now reads "Not found" instead of "Mount unavailable".

## 0.2.6 (2026-11-08)

- **Icecast-style metadata updates.** `GET /admin/metadata` and the legacy `/admin/metadata.xsl` on the streaming listener now work as aliases of `/api/metadata`, so Liquidsoap (`output.icecast`), BUTT, Mixxx and other Icecast-compatible encoders can update the now-playing title instead of getting `404 Not Found`. Same source username and password, same `mode=updinfo`, `mount`, `song` and `charset` handling, and `artist` plus `title` are combined as "artist - title" when `song` is absent. Every other `/admin/...` path is unchanged.

## 0.2.5 (2026-11-08)

**Console behind a path prefix.** When a trusted reverse proxy serves the console under a sub-path and strips it (for example `/28000/ui` forwarded as `/ui`), the proxy can send `X-Forwarded-Prefix: /28000` and the console's pages, scripts, sign-in and session cookie all work under that prefix. The header is only honoured from addresses in `[trusted_proxies]`. See [Behind a path prefix](/guide/operator-console#behind-a-path-prefix).

**Calmer console.**

- The public status page is now just your streams: a dot for live or offline, the codec, and how many people are listening. A notice appears only if the server is draining or shutting down. The version number and the summary line are gone.
- The theme control is an icon (automatic, light or dark) instead of a text label.
- The Overview no longer shows an "Accepting connections" badge. A notice appears only when the server is draining or shutting down.
- The System page and the diagnostics panels read like settings, not a data dump: proper labels, real dates, readable durations, capabilities as tags, and related facts grouped under a heading.
- Smaller statistic cards on the Overview, and the dot-joined summary text under on-air mounts, in relay origins and in chart tooltips is gone.

## 0.2.3 (2026-11-08)

- **Remote management.** `[management] allow_remote = true` lets the admin listener bind a non-loopback address so another system, such as a control panel, can read stats and manage listeners over the network. It needs a management token of at least 32 bytes, can be limited with `allowed_ips`, can be served over HTTPS with `tls = true`, and throttles failed sign-ins (10 per minute per client, then `429`). Without the switch nothing changes: the admin listener still refuses non-loopback addresses.

## 0.2.2 (2026-11-07)

- **HLS listener sessions.** `GET /api/hls/{stream}/listeners` lists the active listeners of an HLS stream served from a directory: IP address, user agent, country, first and last seen, request counts and bytes served. `GET /api/hls` and `GET /api/hls/{stream}` now report `active_sessions` and `session_timeout_seconds`. New setting: `[hls] directory_session_timeout_secs` (default 30).

## 0.2.1 (2026-11-07)

- Releases are built for Linux (x64 and arm64) only; macOS builds were dropped.

## 0.2.0 (2026-11-07)

- Maintenance release. No change to the server.

## 0.1.2 (2026-11-07)

- **Primary and replica servers.** A replica follows a primary's list of streams, and listeners are redirected from a busy primary to the replicas it announces. See [Primary and replica](/guide/replicas).
- **`fallback_when_full`.** Overflow listeners can be sent to a mount's fallback when it reaches its limit. See [Backup streams](/guide/fallback).
- **HLS from a directory.** Quikcast can serve HLS streams from a folder with `[hls] directory`. See [HLS for browsers and apps](/guide/hls).

## 0.1.1 (2026-11-03)

- Maintenance release. No change to behaviour.

## 0.1.0 (2026-11-01)

- **On-demand relays.** A relay can connect only while someone is listening. See [Relay another station](/guide/relays).
- **New mount options:** `charset`, `max_listener_duration` and `intro`. An intro that does not match the live stream's format is skipped.
- `[[mount]]` and `[[relay]]` are accepted as aliases for `[[mounts]]` and `[[relays]]`.

## 0.0.9 (2026-10-31)

- Console visual refinements.
- A `.m3u` playlist is served at the bare stream URL.

## 0.0.8.1 (2026-10-29)

- Maintenance release.

## 0.0.8 (2026-10-29)

- New `[ui] session_duration` sets how long a console sign-in lasts.
- Adding and removing `[[mounts]]` now applies on reload.
- Windows builds were removed.

## 0.0.7 (2026-10-29)

- File descriptor limits are handled gracefully.
- `.m3u`, `.pls` and `.xspf` playlists are served for mounts.
- The default retained audio budget is now 2 GiB.
- Added `ai.md`, a single-file configuration guide for AI agents.

## 0.0.6 (2026-10-25)

- **TLS, PROXY protocol and listener history.**
- **HLS relays.**
- Relays refuse private destinations that a public upstream points them at.
- Docker deployment and IP list files.
- Operator console improvements.

## 0.0.5 (2026-10-13)

- Relay redirects and HLS `If-Range` support.
- Security hardening and a refreshed operator console.

## 0.0.4 (2026-10-10)

- Live fallback and Cloudflare proxy trust.
- Dynamic continuous source mounts.
- Clearer configuration error messages.

## 0.0.1 to 0.0.3 (2026-10-09)

The first releases: the management API with a drain lifecycle, FLAC and mount fallback, access controls, more HLS codecs, signed listener URLs, a small operator console and a bundled GeoIP database.
