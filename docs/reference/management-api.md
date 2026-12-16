# Management API

The management API lets your own software, such as a control panel or a script, see what your server is doing and act on it: list streams and listeners, disconnect them, ban addresses, control relays and drain the server. It is a JSON API under `/api` on the admin address (`admin_listen`, default `127.0.0.1:9090`).

The admin address only accepts connections from the same machine. To reach it from somewhere else, see [Remote access](#remote-access).

To change the "now playing" title, use `/api/metadata` on the **streaming** port (`listen`) with the mount's encoder username and password, not the management token. See [Updating the song title](/guide/connect-encoder#updating-the-song-title).

## Configuration and authentication

Turn the API on with a token:

```sh
mkdir -p secrets
openssl rand -hex 32 > secrets/management-token
```

```toml
[management]
token_file = "secrets/management-token"
```

Set exactly one of `token_file` or `token`. The token is 32 to 512 printable characters without spaces. Use a random one, and do not reuse an encoder or HLS password.

Send it with every request as `Authorization: Bearer <token>`. A missing or wrong token gets `401 unauthorized`, and without a `[management]` section every `/api` request gets `401`. Health checks and `/metrics` on the same address need no token.

```sh
curl -H "Authorization: Bearer $QUIKCAST_TOKEN" http://127.0.0.1:9090/api/server
```

Rules for every request:

- Send no request body. A request with a body or an `Expect` header gets `400 invalid_request`.
- Unknown or repeated query parameters get `400 invalid_request`.
- Responses are JSON and are never cached. Each connection closes after one response, except [listener events](#listener-events).
- A successful `DELETE` of a source or listener returns `204` with no body.
- An unsupported method returns `405 method_not_allowed` with an `Allow` header.


## Remote access

A remote client such as a hosting panel needs only `GET /api/stats`, `GET /api/mounts`, `GET /api/listeners?mount=...&limit=...&after=...` and `DELETE /api/listeners/{id}`. To allow it, set `[management] allow_remote = true`. The settings, the protections Quikcast enforces (token length, failed-authentication throttling, `allowed_ips`, `tls`) and the security caveats are all in [Remote management](/reference/configuration#remote-management).

## Using the examples

Set the admin address and load your token. Use the path of your own `token_file`:

```sh
export QUIKCAST_ADMIN_URL='http://127.0.0.1:9090'
export QUIKCAST_TOKEN="$(cat secrets/management-token)"
```

The examples use `curl -i` to show the status and headers. Response values such as timestamps, counters and IDs are made up: use the ones your own server returns. HLS examples need HLS turned on and a stream published.

## Endpoints

Paths are case-sensitive. To address one mount, add its full path to `/api/mounts`, `/api/sources` or `/api/relays`: the mount `/nested/radio.mp3` is `/api/mounts/nested/radio.mp3`. `GET` requests change nothing.

### GET /api/server

Returns the server's version, state and limits.

| Field | Meaning |
|---|---|
| `name`, `version` | `Quikcast` and its version. |
| `started_at`, `uptime_ms` | When the server started and how long it has run. |
| `state` | `accepting`, `draining` or `shutting_down`. |
| `drain_started_at`, `drain_age_ms` | When draining began. `null` when not draining. |
| `config_generation`, `config_committed_at` | Starts at 1 and goes up with each successful [reload](/guide/production#change-settings-without-stopping). Use it to confirm that a reload worked. |
| `capabilities` | The features this server supports, so a client can check before using one. |
| `limits` | `max_connections`, `max_listeners` and `max_handshakes`. |

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/server"
```

**Example response: 200 OK**

```json
{
  "name": "Quikcast",
  "version": "0.4.2",
  "started_at": 1791460800000,
  "uptime_ms": 60000,
  "config_generation": 1,
  "config_committed_at": 1791460800000,
  "state": "accepting",
  "drain_started_at": null,
  "drain_age_ms": null,
  "capabilities": [
    "mp3",
    "aac-adts",
    "ogg-vorbis",
    "ogg-opus",
    "ogg-flac",
    "flac",
    "icy",
    "management",
    "continuous-relays",
    "hls-mpeg-ts",
    "hls-mpeg-ts-aac",
    "hls-packed-aac",
    "hls-packed-mp3",
    "hls-fmp4-aac",
    "hls-fmp4-flac"
  ],
  "limits": {
    "max_connections": 12000,
    "max_listeners": 10000,
    "max_handshakes": 128
  }
}
```


There is no API call to reload the configuration. Send `SIGHUP` instead (see [change settings without stopping](/guide/production#change-settings-without-stopping)).

### POST /api/server/drain

Stops the server taking new work, so you can restart it without cutting people off mid-session. It returns the same object as [`GET /api/server`](#get-api-server) with `state: "draining"`. Calling it again changes nothing.

**Draining cannot be undone.** To accept traffic again, restart the server.

| While draining | |
|---|---|
| Refused with `503` | New listeners and encoders, and every HLS producer upload or change |
| Carries on | Connected listeners and encoders, uploads already in progress, HLS playback, title updates, the API, health checks and metrics |
| Health | `/health/ready` returns `503`; `/health/live` stays `200` |

Draining does not disconnect anyone or stop the server. When you are ready, send `SIGTERM` or press Ctrl+C.

**Example request**

```sh
curl -i -X POST -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/server/drain"
```

**Example response: 200 OK**

The body is the full `ServerInfo` from [`GET /api/server`](#get-api-server). Only these fields differ:

```json
{
  "state": "draining",
  "drain_started_at": 1791460860000,
  "drain_age_ms": 0
}
```

Use this only when you intend to drain the server. To verify the resulting state, repeat GET `/api/server`; repeated drain requests retain the original `drain_started_at`.

To watch progress, poll `GET /api/server` or `/api/stats`. The number of refused requests is `drain_rejections` in `/api/stats` and `drain_rejections_total` in [`/metrics`](/reference/metrics).


### GET /api/stats

Returns server-wide totals. Counters reset when the server restarts.

| Field | Meaning |
|---|---|
| `uptime_ms` | How long the server has run. |
| `configured_mounts` | Mounts in your configuration. |
| `active_mounts`, `active_sources` | Streams with an encoder or relay feeding them. |
| `active_listeners` | Listeners right now, including estimated [directory HLS](/guide/hls#counting-listeners) listeners. |
| `active_hls_listeners` | The estimated HLS part of `active_listeners`. |
| `active_connections` | Open connections, including this request. |
| `active_handshakes` | Connections still sending their request. |
| `source_connections_total`, `listener_connections_total` | Encoders and listeners accepted since start. |
| `bytes_ingested_total` | Audio bytes received. |
| `bytes_served_total` | Bytes sent to listeners, including song titles and HLS. |
| `slow_consumer_disconnects` | Listeners dropped for falling behind. |
| `authentication_failures` | Wrong passwords or tokens. |
| `rejected_connections` | Connections refused: full, mount in use, bad password or draining. |
| `drain_rejections` | Requests refused because the server was draining. |
| `relays` | Relay totals by state. |
| `hls` | HLS stream and rendition counts and memory use. All zero when HLS is off. |
| `hls_requests`, `hls_segments_served`, `hls_publication_conflicts`, `hls_active_uploads` | HLS traffic. |

For time series, scrape [`/metrics`](/reference/metrics) instead.

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/stats"
```

**Example response: 200 OK**

```json
{
  "uptime_ms": 60000,
  "configured_mounts": 2,
  "active_mounts": 1,
  "active_sources": 1,
  "active_listeners": 1,
  "active_hls_listeners": 0,
  "active_connections": 3,
  "active_handshakes": 0,
  "source_connections_total": 7,
  "listener_connections_total": 12,
  "bytes_ingested_total": 944000,
  "bytes_served_total": 480000,
  "slow_consumer_disconnects": 0,
  "authentication_failures": 0,
  "rejected_connections": 0,
  "drain_rejections": 0,
  "relays": {
    "configured": 1,
    "connecting": 0,
    "connected": 0,
    "backoff": 0,
    "stopped": 1,
    "attempts_total": 0,
    "connections_total": 0,
    "reconnects_total": 0,
    "failures_total": 0,
    "response_body_bytes_total": 0,
    "audio_bytes_total": 0,
    "metadata_rejections_total": 0,
    "allocation_reservation_bytes": 2097152
  },
  "hls": {
    "stream_count": 0,
    "rendition_count": 0,
    "retained_bytes": 0,
    "allocation_reserved_bytes": 0,
    "allocation_budget": 536870912,
    "max_uploads": 4
  },
  "hls_requests": 0,
  "hls_segments_served": 0,
  "hls_publication_conflicts": 0,
  "hls_active_uploads": 0
}
```


### GET /api/mounts

Returns every mount, sorted by path. `dynamic` is `true` for a mount [created by an encoder](/guide/mounts#let-encoders-create-streams-on-demand), which disappears once its source and listeners have gone. Passwords are never included.

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/mounts"
```

**Example response: 200 OK**

```json
[
  {
    "path": "/radio.mp3",
    "source": {
      "generation": 7,
      "connected_at": 1791460801000,
      "age_ms": 59000,
      "connection": {
        "remote_address": "127.0.0.1:53124",
        "client_ip": "127.0.0.1",
        "user_agent": "Example encoder"
      },
      "content_type": "audio/mpeg",
      "format": "mp3",
      "codec": "mp3",
      "source_metadata": {
        "name": "Example Radio",
        "description": "Live music",
        "genre": "Various",
        "url": "https://radio.example.com",
        "public": false,
        "declared_bitrate_kbps": 128,
        "declared_sample_rate_hz": 44100,
        "declared_channels": 2
      },
      "track": {
        "revision": 3,
        "title": "Example Artist - Example Track"
      },
      "bytes_received": 944000,
      "state": "streaming"
    },
    "active_listeners": 1,
    "listener_limit": 64,
    "bytes_ingested": 944000,
    "bytes_served": 480000,
    "state": "accepting"
  }
]
```


### `GET /api/mounts/{mount path}` {#get-api-mounts-mount-path}

Returns one mount, whether or not an encoder is connected. `404 mount_not_found` if there is no such mount.

| Field | Meaning |
|---|---|
| `path` | The mount path. |
| `state` | `accepting`, `draining` or `closed`. |
| `source` | The connected encoder or relay (see [`GET /api/sources`](#get-api-sources-mount-path)), or `null`. |
| `active_listeners`, `listener_limit` | Current listeners and this mount's cap. `null` means no per-mount cap. |
| `bytes_ingested`, `bytes_served` | Totals for this mount since start. |
| `fallback` | The [backup mount](/guide/fallback), or `null`. |
| `access`, `source_access` | How many access rules apply to listeners and encoders. The rules themselves are not shown. |

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/mounts/radio.mp3"
```

**Example response: 200 OK**

```json
{
  "path": "/radio.mp3",
  "source": {
    "generation": 7,
    "connected_at": 1791460801000,
    "age_ms": 59000,
    "connection": {
      "remote_address": "127.0.0.1:53124",
      "client_ip": "127.0.0.1",
      "user_agent": "Example encoder"
    },
    "content_type": "audio/mpeg",
    "format": "mp3",
    "codec": "mp3",
    "source_metadata": {
      "name": "Example Radio",
      "description": "Live music",
      "genre": "Various",
      "url": "https://radio.example.com",
      "public": false,
      "declared_bitrate_kbps": 128,
      "declared_sample_rate_hz": 44100,
      "declared_channels": 2
    },
    "track": {
      "revision": 3,
      "title": "Example Artist - Example Track"
    },
    "bytes_received": 944000,
    "state": "streaming"
  },
  "active_listeners": 1,
  "listener_limit": 64,
  "bytes_ingested": 944000,
  "bytes_served": 480000,
  "state": "accepting"
}
```

When the configured mount has no source, `source` is null and `active_listeners` is zero. The mount itself remains in the response.


### `GET /api/sources/{mount path}` {#get-api-sources-mount-path}

Returns the encoder or relay feeding a mount, or `null` if nothing is connected. `404 mount_not_found` if there is no such mount.

| Field | Meaning |
|---|---|
| `generation` | A number that goes up each time a source connects to this mount. Use it to make sure you disconnect the source you looked at. It starts over after a restart. |
| `connected_at`, `age_ms` | When the source connected. |
| `connection` | `remote_address`, `client_ip` (the real address, behind a [trusted proxy](/guide/https-and-proxies#real-listener-addresses)) and `user_agent`. |
| `content_type`, `format`, `codec` | What is being sent. `format` is `mp3`, `aac-adts`, `ogg-audio` or `flac`. An Ogg `codec` is `null` until it has been identified. |
| `source_metadata` | What the encoder says about the station: `name`, `description`, `genre`, `url`, `public`, `declared_bitrate_kbps`, `declared_sample_rate_hz`, `declared_channels`. Missing values are `null`. These are the encoder's claims, not measurements. |
| `track` | The current `title` (empty if none) and its `revision`. |
| `bytes_received` | Audio bytes received from this source. |
| `state` | `connecting`, `streaming` or `disconnecting`. |

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/sources/radio.mp3"
```

**Example response: 200 OK**

```json
{
  "generation": 7,
  "connected_at": 1791460801000,
  "age_ms": 59000,
  "connection": {
    "remote_address": "127.0.0.1:53124",
    "client_ip": "127.0.0.1",
    "user_agent": "Example encoder"
  },
  "content_type": "audio/mpeg",
  "format": "mp3",
  "codec": "mp3",
  "source_metadata": {
    "name": "Example Radio",
    "description": "Live music",
    "genre": "Various",
    "url": "https://radio.example.com",
    "public": false,
    "declared_bitrate_kbps": 128,
    "declared_sample_rate_hz": 44100,
    "declared_channels": 2
  },
  "track": {
    "revision": 3,
    "title": "Example Artist - Example Track"
  },
  "bytes_received": 944000,
  "state": "streaming"
}
```

A mount with no connected source returns **200 OK** with the body `null`, not `404`. Native FLAC sources also report `sample_rate_hz`, `channels` and `bits_per_sample` once known.


### `DELETE /api/sources/{mount path}` {#delete-api-sources-mount-path}

Disconnects the encoder or relay on a mount. Its listeners move to the [fallback](/guide/fallback) if there is one, and are otherwise disconnected.

Add `?generation=N`, using the value you read from the source, so that you never disconnect a newer source by mistake.

| Status | Meaning |
|---|---|
| `204` | Disconnecting. It may take a moment to finish. |
| `404 mount_not_found` | No such mount. |
| `409 source_not_connected` | Nothing is connected. |
| `409 conflict` | The `generation` is out of date. Read the source again. |

**Example request**

```sh
curl -i -X DELETE -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/sources/radio.mp3?generation=7"
```

**Example response: 204 No Content**

```http
HTTP/1.1 204 No Content
Cache-Control: no-store
```

There is no response body.


### `GET /api/listeners?mount={canonical path}&limit={n}&after={id}` {#get-api-listeners-mount-canonical-path-limit-n-after-id}

Returns the listeners of one mount, a page at a time.

| Parameter | Meaning |
|---|---|
| `mount` | Required. The mount path. |
| `limit` | Page size, 1 to 200. Default 100. |
| `after` | The `next_after` value from the previous page. |

The response has `items` (see [`ListenerInfo`](#get-api-listeners-listener-id)) and `next_after`, which is `null` on the last page. Listeners are not in the order they joined, and people who join or leave while you page through may be missed until you list again.

Returns `400 invalid_pagination` for bad parameters and `404 mount_not_found` for an unknown mount.

**Example request**

```sh
curl -i -G -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  --data-urlencode "mount=/radio.mp3" \
  --data-urlencode "limit=1" \
  "$QUIKCAST_ADMIN_URL/api/listeners"
```

**Example response: 200 OK**

```json
{
  "items": [
    {
      "id": "0123456789abcdef0123456789abcdef",
      "mount": "/radio.mp3",
      "generation": 7,
      "connected_at": 1791460830000,
      "duration_ms": 30000,
      "connection": {
        "remote_address": "127.0.0.1:54210",
        "client_ip": "127.0.0.1",
        "user_agent": "Example player"
      },
      "bytes_sent": 480000,
      "icy_metadata": false,
      "state": "connected"
    }
  ],
  "next_after": "0123456789abcdef0123456789abcdef"
}
```

This example assumes another listener follows this page. Fetch the next page by adding `--data-urlencode "after=0123456789abcdef0123456789abcdef"` to the same request. The final page has `next_after: null`; an empty collection is `{"items":[],"next_after":null}`.


### `GET /api/listeners/{listener_id}` {#get-api-listeners-listener-id}

Returns one listener. `404 listener_not_found` once they have left.

| Field | Meaning |
|---|---|
| `id` | 32 hexadecimal characters, unique to this connection. |
| `mount`, `serving_mount` | The mount they are hearing. |
| `requested_mount` | The mount they asked for. It differs when a [fallback](/guide/fallback) is serving them. |
| `generation` | The source they are listening to. |
| `connected_at`, `duration_ms` | When they joined and how long ago. |
| `connection` | `remote_address`, `client_ip` and `user_agent`. |
| `bytes_sent` | Bytes sent to them, including song titles. |
| `icy_metadata` | Whether their player asked for song titles. |
| `state` | `connected` or `disconnecting`. |

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/listeners/0123456789abcdef0123456789abcdef"
```

**Example response: 200 OK**

```json
{
  "id": "0123456789abcdef0123456789abcdef",
  "mount": "/radio.mp3",
  "generation": 7,
  "connected_at": 1791460830000,
  "duration_ms": 30000,
  "connection": {
    "remote_address": "127.0.0.1:54210",
    "client_ip": "127.0.0.1",
    "user_agent": "Example player"
  },
  "bytes_sent": 480000,
  "icy_metadata": false,
  "state": "connected"
}
```


### `DELETE /api/listeners/{listener_id}` {#delete-api-listeners-listener-id}

Disconnects one listener. `204` means they are being disconnected, and `404 listener_not_found` means they have already gone. Their player may reconnect on its own: to keep them out, [ban the address](#listener-bans-and-link-revocation).

**Example request**

```sh
curl -i -X DELETE -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/listeners/0123456789abcdef0123456789abcdef"
```

**Example response: 204 No Content**

```http
HTTP/1.1 204 No Content
Cache-Control: no-store
```

There is no response body.


### GET /api/hls

Returns every HLS stream, sorted by name. `404 hls_not_found` when HLS is off.

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/hls"
```

**Example response: 200 OK**

```json
[
  {
    "name": "radio",
    "generation": 101,
    "state": "active",
    "playlist_revision": 2,
    "rendition_count": 1,
    "retained_bytes": 192000
  }
]
```

With HLS on and nothing published, the result is `[]`.

When [`[adaptive] directory`](/reference/configuration#directory) is set, each stream folder is listed too, with `"source": "directory"`. A published stream with the same name takes its place. Directory streams have different fields:

```json
{
  "name": "radio",
  "source": "directory",
  "state": "active",
  "playlist_count": 2,
  "retained_bytes": 481920,
  "active_listeners": 12,
  "listener_window_seconds": 60,
  "active_sessions": 14,
  "session_timeout_seconds": 30,
  "playlist_requests": 5231,
  "segment_requests": 5198
}
```

`state` is `active` when the directory holds a playlist and `empty` otherwise. `active_listeners` is the number of distinct client IPs that fetched a playlist or segment within `listener_window_seconds`; the request counters count successful reads since startup. `GET /api/hls/{stream}` returns the same object; the `/renditions` endpoints do not apply to directory streams. `active_sessions` is the number of sessions returned by [`GET /api/hls/{stream}/listeners`](#get-api-hls-stream-listeners).


### `GET /api/hls/{stream}` {#get-api-hls-stream}

Returns one stream: `name`, `generation`, `state` (`active`, `ended` or `deleted`), the master `playlist_revision`, `rendition_count`, and `retained_bytes` (segment data held in memory). `404 hls_not_found` if there is no such stream or HLS is off.

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/hls/radio"
```

**Example response: 200 OK**

```json
{
  "name": "radio",
  "generation": 101,
  "state": "active",
  "playlist_revision": 2,
  "rendition_count": 1,
  "retained_bytes": 192000
}
```


### `GET /api/hls/{stream}/listeners` {#get-api-hls-stream-listeners}

Lists the active listener sessions of a directory stream (see [`[adaptive] directory`](/reference/configuration#directory)), most recently active first. Returns `[]` when nobody is listening; 404 `hls_not_found` for an unknown stream, an ingested stream (not tracked) or disabled HLS.

HLS has no connection, so a session is one client address plus user agent. It is active if it fetched a playlist or segment within [`directory_session_timeout_secs`](/reference/configuration#directory-session-timeout-secs) (default 30). The client address honours `[trusted_proxies]` and `X-Forwarded-For`. At most 10,000 sessions are kept per stream; the least recently active are evicted first. Sessions reset on restart.

Each session has `id` (16 hex characters, the same for the same address and player), `ip`, `user_agent` (up to 256 characters, or `null`), `country` ([ISO 3166-1 alpha-2](https://en.wikipedia.org/wiki/ISO_3166-1_alpha-2) from the country database, or `null` for private or unknown addresses), `first_seen` and `last_seen` (Unix seconds), `duration_seconds` (`last_seen - first_seen`), `playlist_requests`, `segment_requests` (successful `GET`s, including initialization files) and `bytes_served` (response body bytes, `0` for `304`).

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/hls/radio/listeners"
```

**Example response: 200 OK**

```json
[
  {
    "id": "9f3a1c5e7b2d4086",
    "ip": "203.0.113.8",
    "user_agent": "AppleCoreMedia/1.0.0 (iPhone)",
    "country": "US",
    "first_seen": 1767225600,
    "last_seen": 1767225690,
    "duration_seconds": 90,
    "playlist_requests": 45,
    "segment_requests": 44,
    "bytes_served": 1843200
  }
]
```


### `GET /api/hls/{stream}/renditions` {#get-api-hls-stream-renditions}

Returns the renditions (quality levels) of a published stream, sorted by name. `404 hls_not_found` if there is no such stream or HLS is off.

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/hls/radio/renditions"
```

**Example response: 200 OK**

```json
[
  {
    "name": "audio",
    "generation": 102,
    "state": "active",
    "bandwidth": 128000,
    "codecs": "mp4a.40.2",
    "target_duration": 4,
    "playlist_revision": 5,
    "media_sequence": 10,
    "advertised_segment_count": 3,
    "retained_segment_count": 3,
    "format": "mpeg-ts",
    "container": "mpeg-ts",
    "codec": "aac",
    "content_type": "video/mp2t",
    "initialization_object": null,
    "initialization_object_count": 0,
    "media_object_count": 3,
    "audio_properties": null,
    "retained_bytes": 192000,
    "allocation_reserved_bytes": 262144,
    "allocation_budget": 134217728,
    "last_segment_ingest_at": 1791460858000,
    "last_playlist_publication_at": 1791460859000
  }
]
```


### `GET /api/hls/{stream}/renditions/{rendition}` {#get-api-hls-stream-renditions-rendition}

Returns one rendition. `404 hls_not_found` if there is no such stream or rendition, or HLS is off.

| Field | Meaning |
|---|---|
| `name`, `generation`, `state` | State is `active`, `ended` or `deleted`. |
| `bandwidth`, `codecs` | As declared by your producer. |
| `format`, `container`, `codec`, `content_type` | The kind of media. See the [supported combinations](/reference/hls-ingest-api#supported-combinations). |
| `target_duration` | Segment length in seconds. |
| `playlist_revision`, `media_sequence` | The published playlist version and its first segment number. |
| `advertised_segment_count`, `retained_segment_count`, `media_object_count` | Segments in the playlist and held in memory. |
| `initialization_object`, `initialization_object_count` | fMP4 initialization files. |
| `audio_properties` | `sample_rate_hz`, `channels` and `bits_per_sample`, or `null`. |
| `retained_bytes`, `allocation_reserved_bytes`, `allocation_budget` | Memory use. |
| `last_segment_ingest_at`, `last_playlist_publication_at` | When your producer was last active. Use these to spot a stalled producer. |

To publish, end or delete streams, use the [HLS ingest API](/reference/hls-ingest-api).

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/hls/radio/renditions/audio"
```

**Example response: 200 OK**

```json
{
  "name": "audio",
  "generation": 102,
  "state": "active",
  "bandwidth": 128000,
  "codecs": "mp4a.40.2",
  "target_duration": 4,
  "playlist_revision": 5,
  "media_sequence": 10,
  "advertised_segment_count": 3,
  "retained_segment_count": 3,
  "format": "mpeg-ts",
  "container": "mpeg-ts",
  "codec": "aac",
  "content_type": "video/mp2t",
  "initialization_object": null,
  "initialization_object_count": 0,
  "media_object_count": 3,
  "audio_properties": null,
  "retained_bytes": 192000,
  "allocation_reserved_bytes": 262144,
  "allocation_budget": 134217728,
  "last_segment_ingest_at": 1791460858000,
  "last_playlist_publication_at": 1791460859000
}
```


## Errors, times, and health

Errors are JSON with a stable `code` you can check in your program:

```json
{
  "error": {
    "code": "mount_not_found",
    "message": "Mount not found"
  }
}
```

Any endpoint can return `401 unauthorized`, `400 invalid_request`, `404 endpoint_not_found`, `405 method_not_allowed` or `500 internal_error`. Other codes are listed with their endpoint. Error messages never include passwords or file paths.

Times in fields ending `_at` are milliseconds since 1 January 1970 (UTC). Durations are in milliseconds.

### Example error responses

Missing authentication:

```sh
curl -i "$QUIKCAST_ADMIN_URL/api/server"
```

**401 Unauthorized**, with `WWW-Authenticate: Bearer realm="Quikcast management"`:

```json
{
  "error": {
    "code": "unauthorized",
    "message": "Authentication required"
  }
}
```

Unknown mount:

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/mounts/missing.mp3"
```

**404 Not Found**:

```json
{
  "error": {
    "code": "mount_not_found",
    "message": "Mount not found"
  }
}
```

Invalid listener pagination:

```sh
curl -i -G -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  --data-urlencode 'mount=/radio.mp3' --data-urlencode 'limit=201' \
  "$QUIKCAST_ADMIN_URL/api/listeners"
```

**400 Bad Request**:

```json
{
  "error": {
    "code": "invalid_pagination",
    "message": "Invalid listener pagination"
  }
}
```

A source DELETE with a stale `generation` on a mount that currently has a different source returns **409 Conflict**:

```json
{
  "error": {
    "code": "conflict",
    "message": "Source generation changed"
  }
}
```

If the mount exists but has no source, source DELETE returns **409 Conflict**:

```json
{
  "error": {
    "code": "source_not_connected",
    "message": "Source not connected"
  }
}
```

Relay POST/DELETE with a stale `revision` returns **409 Conflict**:

```json
{
  "error": {
    "code": "conflict",
    "message": "Resource changed"
  }
}
```

A relay POST during drain returns **503 Service Unavailable**:

```json
{
  "error": {
    "code": "server_draining",
    "message": "Server draining"
  }
}
```

An unsupported method returns **405 Method Not Allowed**, with the allowed methods in the `Allow` header:

```json
{
  "error": {
    "code": "method_not_allowed",
    "message": "Method not allowed"
  }
}
```

## Client addresses

`client_ip` is the visitor's real address when Quikcast is behind a proxy listed in [`[trusted_proxies]`](/reference/configuration#trusted-proxies); otherwise it is the address that connected. Access rules, bans and per-address limits use the same address. See [HTTPS and proxies](/guide/https-and-proxies#real-listener-addresses).


## Continuous relay operations

See and control your [relays](/guide/relays). A relay is addressed by its mount path. The upstream address and password can only be changed in the configuration file.

| Field | Meaning |
|---|---|
| `mount` | The mount the relay feeds. |
| `state` | `connecting`, `connected`, `backoff` (waiting to retry) or `stopped`. |
| `desired_running` | `false` after you stop it. |
| `stopped_reason` | Why it is stopped, such as `idle` for an on-demand relay with no listeners. |
| `upstream_count`, `current_upstream_index`, `current_upstream` | Which upstream is in use. Only its scheme, host and port are shown. |
| `upstream_usable` | `true` once playable audio has arrived. |
| `attempt_cycle`, `consecutive_failures`, `last_failure`, `last_error` | What has been going wrong. |
| `next_retry_at`, `retry_in_ms`, `retry_delay_ms` | When the next attempt happens. |
| `revision` | Changes when the relay is started or stopped. Send it back to avoid acting on stale information. |
| `generation` | The current source session on the mount. |
| `last_upstream_status` | The last HTTP status from the upstream. |
| `*_total` | Counts of attempts, connections, reconnects, bytes and rejected titles. |

If the upstream in use fails, the relay moves to the next one. It does not switch back to the first while the backup is working. A reload that leaves the upstream list unchanged keeps the current one.

### GET /api/relays

Returns an array of all configured relays; no relays returns `[]`. No query parameters.

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/relays"
```

**Example response: 200 OK**

```json
[
  {
    "mount": "/remote.mp3",
    "upstream_count": 1,
    "current_upstream_index": 0,
    "current_upstream": "https://origin.example",
    "upstream_usable": true,
    "attempt_cycle": 2,
    "consecutive_failures": 0,
    "last_failure": null,
    "state": "connected",
    "desired_running": true,
    "revision": 4,
    "attempt": 2,
    "generation": 9,
    "connected_at": 1791460830000,
    "connection_age_ms": 30000,
    "next_retry_at": null,
    "retry_in_ms": null,
    "retry_delay_ms": null,
    "stopped_reason": null,
    "last_error": null,
    "last_upstream_status": 200,
    "attempts_total": 2,
    "connections_total": 2,
    "reconnects_total": 1,
    "response_body_bytes_total": 481024,
    "audio_bytes_total": 480000,
    "metadata_rejections_total": 0,
    "allocation_reservation_bytes": 2097152
  }
]
```

### `GET /api/relays/{mount path}` {#get-api-relays-mount-path}

Inspect a configured relay. No query parameters. Unknown relay returns 404 `relay_not_found`.

**Example request**

```sh
curl -i -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/relays/remote.mp3"
```

**Example response: 200 OK**

```json
{
  "mount": "/remote.mp3",
  "upstream_count": 1,
  "current_upstream_index": 0,
  "current_upstream": "https://origin.example",
  "upstream_usable": true,
  "attempt_cycle": 2,
  "consecutive_failures": 0,
  "last_failure": null,
  "state": "connected",
  "desired_running": true,
  "revision": 4,
  "attempt": 2,
  "generation": 9,
  "connected_at": 1791460830000,
  "connection_age_ms": 30000,
  "next_retry_at": null,
  "retry_in_ms": null,
  "retry_delay_ms": null,
  "stopped_reason": null,
  "last_error": null,
  "last_upstream_status": 200,
  "attempts_total": 2,
  "connections_total": 2,
  "reconnects_total": 1,
  "response_body_bytes_total": 481024,
  "audio_bytes_total": 480000,
  "metadata_rejections_total": 0,
  "allocation_reservation_bytes": 2097152
}
```

### `POST /api/relays/{mount path}` {#post-api-relays-mount-path}

Start a stopped relay or reconnect a running relay. Read its current revision first; this example uses revision 4.

**Example request**

```sh
curl -i -X POST -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/relays/remote.mp3?revision=4"
```

**Example response: 202 Accepted**

```json
{
  "mount": "/remote.mp3",
  "upstream_count": 1,
  "current_upstream_index": 0,
  "current_upstream": "https://origin.example",
  "upstream_usable": true,
  "attempt_cycle": 2,
  "consecutive_failures": 0,
  "last_failure": null,
  "state": "connected",
  "desired_running": true,
  "revision": 5,
  "attempt": 2,
  "generation": 9,
  "connected_at": 1791460830000,
  "connection_age_ms": 30000,
  "next_retry_at": null,
  "retry_in_ms": null,
  "retry_delay_ms": null,
  "stopped_reason": null,
  "last_error": null,
  "last_upstream_status": 200,
  "attempts_total": 2,
  "connections_total": 2,
  "reconnects_total": 1,
  "response_body_bytes_total": 481024,
  "audio_bytes_total": 480000,
  "metadata_rejections_total": 0,
  "allocation_reservation_bytes": 2097152
}
```

`202` means the request was accepted. The response may still show the old connection, so poll `GET /api/relays/remote.mp3` to follow it. This also sends the relay back to its first upstream. A stale revision returns 409 `conflict`; a start/reconnect during drain returns 503 `server_draining`.

### `DELETE /api/relays/{mount path}` {#delete-api-relays-mount-path}

Stop the relay and stop it retrying, until you start it again or the server restarts. This example assumes the current revision is 4.

**Example request**

```sh
curl -i -X DELETE -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/relays/remote.mp3?revision=4"
```

**Example response: 202 Accepted**

```json
{
  "mount": "/remote.mp3",
  "upstream_count": 1,
  "current_upstream_index": 0,
  "current_upstream": "https://origin.example",
  "upstream_usable": true,
  "attempt_cycle": 2,
  "consecutive_failures": 0,
  "last_failure": null,
  "state": "connected",
  "desired_running": false,
  "revision": 5,
  "attempt": 2,
  "generation": 9,
  "connected_at": 1791460830000,
  "connection_age_ms": 30000,
  "next_retry_at": null,
  "retry_in_ms": null,
  "retry_delay_ms": null,
  "stopped_reason": "administrative_stop",
  "last_error": null,
  "last_upstream_status": 200,
  "attempts_total": 2,
  "connections_total": 2,
  "reconnects_total": 1,
  "response_body_bytes_total": 481024,
  "audio_bytes_total": 480000,
  "metadata_rejections_total": 0,
  "allocation_reservation_bytes": 2097152
}
```

Stopping takes a moment, so the response can still show `state: "connected"`. Poll until it is `stopped`. Stop remains available during drain. A stale revision returns 409 `conflict`.

## Listener history

`GET /api/history` reports volatile listener history for the whole server (including estimated directory HLS listeners); add `mount=/radio.mp3` for one mount (percent-encode nested paths) and `minutes=N` (1–1440, default 60) to limit the per-minute window. History covers the last 24 hours, is kept in memory and resets on restart. A dynamic mount's history ends when the mount is cleaned up; the server-wide view is unaffected.

```json
{
  "mount": null,
  "window_minutes": 60,
  "retention_minutes": 1440,
  "peak_listeners_24h": 41,
  "listener_starts_24h": 318,
  "unique_listeners_estimate_24h": 207,
  "minutes": [{"start_ms": 1790000000000, "peak_listeners": 12, "listener_starts": 3}],
  "hours": [{"start_ms": 1789999200000, "unique_listeners_estimate": 88}]
}
```

`peak_listeners` is the most people listening at once in that minute, and `listener_starts` is how many joined. Unique-listener counts are estimates (about 3% error), and listener addresses are not stored. `400 invalid_request` for bad parameters, `404 mount_not_found` for an unknown mount.

## Listener events

`GET /api/events` is a [Server-Sent Events](https://html.spec.whatwg.org/multipage/server-sent-events.html) stream of listener and source changes, so a control panel can react to a join or leave instead of polling `/api/listeners`. It uses the same management token and error responses as the rest of `/api`, and `/api/server` advertises the `listener-events` capability.

```sh
curl -N -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:9090/api/events?after=120"
```

```text
retry: 3000

id: 9f2c04b17a6d3e58:121
event: listener.connected
data: {"at":1790000000123,"id":"c0ffee00112233445566778899aabbcc","mount":"/radio.mp3","requested_mount":"/radio.mp3","ip":"203.0.113.9","user_agent":"VLC/3.0","connected_at":1790000000120}

id: 9f2c04b17a6d3e58:122
event: listener.disconnected
data: {"at":1790000090456,"id":"c0ffee00112233445566778899aabbcc","mount":"/radio.mp3","duration_ms":90336,"bytes_sent":1441792,"reason":"client_disconnected"}

: keepalive
```

Every event has `at` (Unix milliseconds) and uses the same `id` as `/api/listeners`.

| Event | Fields besides `at` |
| --- | --- |
| `listener.connected` | `id`, `mount` (serving mount), `requested_mount`, `ip`, `user_agent`, `connected_at` |
| `listener.disconnected` | `id`, `mount`, `duration_ms`, `bytes_sent`, `reason` (a [disconnect reason](/reference/metrics#disconnect-reasons) such as `client_disconnected`, `slow_consumer`, `administrative_disconnect` or `shutdown`) |
| `listener.moved` | `id`, `from`, `mount`, `requested_mount`: the listener moved to another mount, for example when a source returned and it left a fallback |
| `source.connected` | `mount`, `source_id` |
| `source.disconnected` | `mount`, `source_id`, `reason` |
| `reset` | `reason`, `epoch`, `seq` |

**Cursors.** Each event's SSE `id` is `EPOCH:SEQ`. `SEQ` rises by one for every event. `EPOCH` is random per process, so it changes on restart. To resume, send `?after=SEQ` (add `&epoch=EPOCH` to have a restart detected) or the standard `Last-Event-ID` header, which browsers' `EventSource` sends by itself. Quikcast keeps the last 4,096 events, replays what you missed and then continues live.

**`reset` means re-list.** Quikcast sends `reset` instead of replaying when it cannot honour the cursor, and then carries on from the current `seq`. List `/api/listeners` for every mount, replace what you hold, and apply later events by listener `id`. The `reason` is one of:

- `no_cursor`: the request had no `after` or `Last-Event-ID`. Every first connection starts with a reset.
- `cursor_too_old`: some events after your cursor are no longer kept.
- `lagged`: your connection read too slowly and missed events.
- `epoch_changed`: the cursor is from before a restart.
- `cursor_unknown`: the cursor is ahead of anything the server has recorded.

**Limits and behaviour.**

- Events are in memory and lost on restart. Quikcast starts recording when the first subscriber connects, so earlier events cannot be replayed and the first stream always starts with a reset.
- A comment line `: keepalive` is sent after 15 seconds without events, so proxies and half-open connections are noticed. A client that stops reading is closed by the normal write timeout.
- The stream holds one of the admin listener's 32 connections for as long as it is open. One subscriber per control panel is enough. Disable proxy buffering if you put a proxy in front (`X-Accel-Buffering: no` is sent).
- Streams end when the server shuts down. Reconnect with your last cursor.
- Keep polling `/api/listeners` as a slow safety net: the feed tells you what changed, and the listing remains the source of truth.
- Only `GET` is accepted. Unknown parameters or a non-numeric `after` return `400 invalid_request`.

## Listener bans and link revocation

Two groups of endpoints act on listeners at runtime. Both are kept **in memory**: they are lost on restart, every entry expires, and the lists are bounded. They are not shared between [replicas](/guide/replicas), so send the call to each node. Requests take query parameters and no body. `/api/server` advertises `listener-bans` and `listener-link-revocation`.

### GET /api/bans

Returns `{"items": [{"ip", "expires_in_seconds", "reason"}]}`: the active bans.

### `POST /api/bans?ip={address or CIDR}&ttl_seconds={n}&reason={text}&kick={true|false}` {#post-api-bans-ip-address-or-cidr-ttl-seconds-n-reason-text-kick-true-false}

Refuses an address or range, on mounts and HLS, before any other access rule. `ip` is required. `ttl_seconds` is 1 to 2,592,000 and defaults to 3,600. `reason` is optional, up to 128 bytes, and is kept for the list and the log. With `kick=true` every connected listener in that range is disconnected too. Responds `201` with `{"ip", "expires_in_seconds", "kicked_listeners"}`. Banning the same `ip` text again replaces its entry. At most 1,024 bans are held (`507 ban_list_full`). A banned listener gets a plain `403`.

### `DELETE /api/bans?ip={address or CIDR}` {#delete-api-bans-ip-address-or-cidr}

Lifts a ban, using the same text it was created with. `204`, or `404 ban_not_found`.

```sh
curl -X POST -H "Authorization: Bearer $QUIKCAST_TOKEN" \
  "$QUIKCAST_ADMIN_URL/api/bans?ip=203.0.113.0%2F24&ttl_seconds=86400&kick=true&reason=scraper"
```

### GET /api/revocations

Returns `{"items": [{"signature", "expires_in_seconds"}]}`: the revoked [signed links](/guide/signed-urls#revoke-a-single-link).

### `POST /api/revocations?sig={signature}&expires={unix seconds}` {#post-api-revocations-sig-signature-expires-unix-seconds}

Stops one signed link from working before it expires, without rotating the key. Pass the link's own `sig` and `expires`. `expires` must be in the future and within a week. The entry is dropped when the link would have expired anyway. Responds `201` with the list; `507 revocation_list_full` at 10,000 entries. Existing playback sessions are not interrupted; end them with a ban and `kick`, or `DELETE /api/listeners/{id}`.

### `DELETE /api/revocations?sig={signature}` {#delete-api-revocations-sig-signature}

Re-enables a link. `204`, or `404 revocation_not_found`.

## Rules file

### GET /api/rules

The state of the [rules file](/reference/rules). Without `rules_file` it returns `{"enabled": false}`. Otherwise:

```json
{
  "enabled": true,
  "file": "security.qc",
  "loaded_at": 1791460800000,
  "listener_default": "allow",
  "source_default": "allow",
  "rules": [
    {"name": "staff", "scope": "listener", "action": "allow", "line": 7, "hits": 1203},
    {"name": "datacenters", "scope": "listener", "action": "deny", "line": 8, "hits": 57}
  ],
  "lists": [
    {
      "name": "feed",
      "source": "https://lists.example.com/blocked.txt",
      "entries": 4821,
      "loaded_at": 1791460803000,
      "changed_at": 1791457200000,
      "last_error": null
    }
  ]
}
```

`name` is the rule's label, or `null` for a rule without one (use `line` to find it). `hits` counts matches since the rules last loaded, so it resets on reload. `loaded_at` and `changed_at` are Unix epoch milliseconds, or `null` for a remote list that has not loaded yet. A list's `source` is its URL with any query string removed, or its file path. Tokens are never shown. `/api/server` advertises `rules-file`.
