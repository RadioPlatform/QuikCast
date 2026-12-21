# Quikcast: configuration guide for AI agents

This file is the complete documentation for configuring **Quikcast**, a self-hosted audio streaming server (an Icecast/SHOUTcast-style server). It is written for AI agents that need to produce, edit, validate or troubleshoot a Quikcast configuration without any other context. If this file and your installed version disagree, trust `quikcast --check`.

## How to use this file

1. Read **"Core facts"** and **"Agent workflow"** below first. They are enough for most tasks.
2. Use the **"Task recipes"** to find the smallest config for what the user wants.
3. Look up exact keys, defaults and ranges in **Part 5 (Configuration reference)** or **Appendix A** (an example config listing every option with its default).
4. Always finish by running `quikcast --config <file> --check`.

## Core facts

- **Each Quikcast process reads its own config** (TOML, max 128 KiB), passed with `--config PATH` or the `QUIKCAST_CONFIG` environment variable. There is no built-in default location; the service that the install script sets up uses `/etc/quikcast/quikcast.toml`.
- **Unknown keys are rejected at startup.** A typo is an error, never silently ignored. Do not invent keys; only use keys that appear in this file.
- **Root keys first.** `listen`, `admin_listen` and `log_filter` must come before the first `[table]` header, or TOML assigns them to that table.
- **`*_file` paths resolve relative to the config file's directory**, not the working directory. `~` and `$VARIABLES` are not expanded.
- **Secrets live in files**, referenced with `secret_file`/`token_file`/`password_file`. Secrets are 16-512 bytes; one final newline is stripped. Generate one with `openssl rand -hex 16 > secrets/radio-source`. Inline `secret = "..."` exists but prefer files. For every credential setting, set **exactly one** of the file or inline form.
- **Use a distinct secret per scope** (each mount, the HLS ingest credential, the management token, signing keys). The HLS secret must differ from every mount secret.
- **Usernames** are 1-64 ASCII graphic bytes, no whitespace or `:`. The default source username is `source`.
- **Two listeners.** `listen` (default `127.0.0.1:8000`) is public: listeners, encoders, HLS. `admin_listen` (default `127.0.0.1:9090`) is private and **must be a loopback address** unless `[management] allow_remote = true` is set (which also needs a token; see Part 5): it serves `/health/live`, `/health/ready`, `/metrics`, the management API and the HLS ingest API. In Docker set `listen = "0.0.0.0:8000"` and keep `admin_listen` on loopback and the admin port unpublished unless the user needs remote management.
- **A mount** is a stream path such as `/radio.mp3` fed by one encoder at a time. Paths start with `/`, have no trailing `/`, use only letters, digits and `/ . _ - ~`, are case-sensitive, and must not be `/` or sit under the reserved prefixes `/api`, `/admin`, `/internal`, `/health`, `/metrics`, `/hls`, `/ui`, `/console`. Nested paths such as `/stations/jazz` are fine; there is no parent/child relationship between `/stations` and `/stations/jazz`. 1 to `limits.max_mounts` static mounts (default 64, max 1024).
- **Mounts need credentials** (`secret_file` or `secret`) unless `[sources]` supplies usable global source credentials.
- **Playlist files.** Appending `.m3u`, `.pls` or `.xspf` to a mount path (for example `/stations/jazz.m3u`) returns a one-entry playlist pointing at the stream. See "Playlist files" in Part 2.
- **Reloading.** `kill -HUP <pid>` reloads policy, proxy, credential, fallback, relay and HLS CORS/auth settings atomically; a failed reload keeps the old config. Adding or removing a `[[mounts]]` also reloads: a new stream appears without touching the others, and a removed one disconnects its encoder and listeners. Listening addresses, a mount's `listener_limit`, enabling/disabling `[tls]`, every `[limits]` value and HLS capacity settings need a **restart**. Full table: "What can be reloaded" in Part 5.
- **Logs** go to standard output, which must be a terminal, pipe or socket (not a regular file). `QUIKCAST_LOG` overrides `log_filter`.

## Agent workflow

1. **Clarify the goal** only if needed: which stream path(s), where encoders connect from, whether TLS is terminated by Quikcast or a proxy, whether listeners are public, signed or restricted.
2. **Start from the smallest config** that works (recipes below), then add features one table at a time.
3. **Create the secret files** the config references (`mkdir secrets && openssl rand -hex 16 > secrets/radio-source`). Never print or commit secret contents.
4. **Validate**: `quikcast --config quikcast.toml --check`. It parses the file, reads every secret, list, certificate and database, and prints `<file>: configuration ok` (exit 0) or the exact failing setting (exit 1). It never starts the server and never prints secrets. Fix and re-run until it passes.
5. **Apply**: restart, or `kill -HUP` if only reloadable settings changed.
6. **Verify**: `curl http://127.0.0.1:9090/health/ready` (should print `ready`), `curl http://127.0.0.1:9090/metrics`, and connect a test encoder (see Part 1, "Connect an encoder", and the FFmpeg test-tone command in the quickstart).

## Minimal config

```toml
[[mounts]]
path = "/radio.mp3"
secret_file = "secrets/radio-source"
```

Everything else has defaults (listens on `127.0.0.1:8000`, admin on `127.0.0.1:9090`). An encoder connects to `http://HOST:8000/radio.mp3` with username `source` and the secret as password; listeners play the same URL.

## Task recipes

Each recipe is a fragment to merge into the config. Details and all options are in the referenced parts.

| Goal | Add this | Read |
|---|---|---|
| Public radio on a LAN/internet host | `listen = "0.0.0.0:8000"` (root key, before any table) | Part 3, "HTTPS and proxies" |
| Native HTTPS | `[tls]` with `cert_file` and `key_file` (PEM). Omit to terminate TLS in a proxy. With the install script: `qc tls --domain NAME`. | Part 3 |
| Behind a reverse proxy / CDN, real client IPs | `[trusted_proxies]` with `ips = [...]`, or `providers = ["cloudflare"]`, or `proxy_protocol = true` | Part 3 |
| Backup stream when the encoder drops | On the mount: `fallback = "/backup.mp3"` (another configured mount; chains up to 8) | Part 2, "Backup streams" |
| Rebroadcast someone else's stream | `[[relays]]` with `mount`, plus `url`, `urls` or `upstreams` (exactly one). The mount must exist under `[[mounts]]` and is then owned by the relay (no encoder). Max 64 relays. | Part 2, "Relay another station" |
| Copy every stream of another Quikcast server | `[primary]` (list sharing, with a replica password) on the server with encoders; `[replica]` (`primary` address, password) on the other. No `[[mounts]]` needed on the replica. | Part 2, "Primary and replica" |
| Browser/app friendly HLS | `[adaptive]` with `secret_file` (differs from mount secrets); an encoder pushes segments to the admin-side ingest API | Part 2, "HLS", and the HLS ingest API |
| Limit who can listen (IP, user agent, country) | Global `[access]` and/or per-mount `[mounts.access]` (ANDed) | Part 3, "Limit who can listen" |
| Expiring private links | Per mount `[mounts.listener_auth]` with `type = "signed_url"` and `secret_file` | Part 3, "Signed, expiring links" |
| Restrict which IPs may connect encoders | `[mounts.source_access]` (IP only; credentials still apply) | Part 3 |
| Let encoders create mounts on demand | `[sources]` with `allow_dynamic_mounts = true` plus `username` and `secret_file`/`secret` | Part 2, "Streams and mounts" |
| Management API (automation) | `[management]` with exactly one of `token_file` / `token`. Without it every `/api` request is rejected. | Part 5, "Management API" |
| Operator web console | `[console]` (alias `[ui]`; use one spelling per file) with `enabled = true`, `mode`, `username`, `password_file`; `secure_cookie = true` behind HTTPS | Part 4, "Operator console" |
| Public "is the station live?" page | `[console]` with `enabled = true` and `mode = "public"` (or `"both"`). It lists every mount, including encoder-created ones, unless `public_mounts` names some (configured mounts only) or is `[]`. | Part 4, "Operator console" |
| Handle more listeners / tune memory | `[limits]` (restart). Startup rejects combinations whose memory budgets do not fit; the message says how much. | Part 5, "Capacity and limits" |
| Deploy in Docker/Dokploy | Start from Appendix C; `listen = "0.0.0.0:8000"`, admin stays loopback unless remote management is needed | Part 4, "Deploy on Dokploy" |

## Common mistakes

- Putting `listen`/`admin_listen`/`log_filter` after a `[table]` header.
- Setting both `secret` and `secret_file` (or neither) on a mount, HLS, `[sources]` or `[management]`.
- Using paths relative to the shell instead of the config file.
- A non-loopback `admin_listen` without `[management] allow_remote = true` and a token (rejected at startup).
- A `[[relays]]` `mount` that does not match a `[[mounts]]` `path` exactly.
- A `fallback` that names a mount that is not configured.
- Reusing one secret for several mounts or for HLS.
- An empty `ip_allow_file` (an allow list with no rules would admit everyone, so it is rejected; an empty deny file is fine).
- Testing a country allow list from `127.0.0.1`: private addresses have no country and fail the allow list.
- Expecting `kill -HUP` to change `[limits]` or a mount's `listener_limit`; those need a restart. Removing a `[[mounts]]` entry on reload disconnects its encoder and listeners.
- Redirecting stdout to a regular file (use a pipe, `tee`, systemd or Docker).
- Forgetting that a mount is `404` for listeners until an encoder is connected, unless it has a `fallback` or silence turned on (see "Keep listeners connected (silence)").

## Command line, in brief

```text
quikcast [--config PATH] [--check]      # --check validates and exits; -h/--help; -V/--version
```

Signals: `SIGHUP` reload (all or nothing), `SIGTERM`/`SIGINT` graceful shutdown. Exit code `0` success, `1` error. Full detail in Part 5, "Command line and signals".

## Installing and managing on Linux (install script and `qc`)

On Linux, the install script installs `quikcast` and a helper called `qc` into `/usr/local/bin`:

```text
curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh                 # binary + qc
curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh -s -- --service # also a systemd service, user and starter config
```

With `--service` the configuration is `/etc/quikcast/quikcast.toml` and secrets are in `/etc/quikcast/secrets/`. Prefer `qc` to hand-editing there: every change is made on a copy, validated with `--check`, and only then saved (the previous file is kept as `quikcast.toml.bak`).

| Command | What it does |
|---|---|
| `qc setup`, `qc menu`, `qc info`, `qc doctor` | Guided setup, a menu, a one-screen summary, a health check that explains problems |
| `qc listen ADDR` | Set the public address, for example `0.0.0.0:8000` |
| `qc tls --domain NAME` (repeatable), `qc tls --cert F --key F`, `qc tls off` | HTTPS with a free Let's Encrypt certificate (one certificate for all names; needs certbot), or your own |
| `qc console on [--status-page]`, `qc console off` | The operator console and the optional public status page |
| `qc management on [--ip ADDR]... [--any-ip --yes] [--local] [--port N]`, `qc management off` | The management API: private to this machine, or reachable from the given IPs, with its own token and HTTPS when available |
| `qc password [reset encoder\|console\|management\|all]` | Show or replace the encoder, console and management secrets |
| `qc config`, `qc check` | Edit the config safely; validate it |
| `qc update [--restart]`, `qc rollback`, `qc version` | Update, undo an update, show versions |
| `qc status\|start\|stop\|restart\|reload`, `qc logs [-f]` | Control the service. Changing the address, HTTPS or remote management needs a restart; most other settings apply with `qc reload`. |

## Table of contents

<!-- TOC -->

Internal cross-references in the pages below read `(see "Page title")` and point at another page in this file.
