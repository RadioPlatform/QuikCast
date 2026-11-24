# Run with Docker

Quikcast is published as a ready-made image for x86_64 and arm64 at `ghcr.io/radioplatform/quikcast`. It is the same program as the release download, running as a non-root user, with nothing else to install. This page takes you from nothing to a running station, then covers updates, your own config, proxies and problems.

You need Docker (or Docker Desktop). To deploy on Dokploy instead, see [Deploy on Dokploy](/guide/dokploy).

## Quick start

Docker Compose is the easiest way to run Quikcast: the settings live in a file you can keep, and updating is one command. Everything below shows Compose first and plain `docker run` beside it.

**1. Make a folder and a password.** Your encoder needs a password to broadcast. It lives in a file, never in the config.

```sh
mkdir quikcast && cd quikcast
mkdir secrets
openssl rand -hex 16 > secrets/radio-source
chmod 644 secrets/radio-source
```

That makes a random 32-character password. The `chmod` matters: the container runs as a non-root user and must be able to read the file.

**2. Start it.** This uses the example config that ships inside the image: one stream at `/radio.mp3`, listening on port 8000.

::: code-group

```yaml [docker-compose.yml]
services:
  quikcast:
    image: ghcr.io/radioplatform/quikcast:latest
    restart: unless-stopped
    ports:
      - "8000:8000"          # the public listener. Never publish 9090.
    volumes:
      - ./secrets:/etc/quikcast/secrets:ro
    ulimits:
      nofile:
        soft: 65536
        hard: 65536
    stop_grace_period: 15s
```

```sh [docker run]
docker run -d --name quikcast --restart unless-stopped \
  --ulimit nofile=65536:65536 \
  -p 8000:8000 \
  -v "$PWD/secrets:/etc/quikcast/secrets:ro" \
  ghcr.io/radioplatform/quikcast:latest
```

:::

With Compose, save the file as `docker-compose.yml` in the `quikcast` folder, then run:

```sh
docker compose up -d
```

**3. Send some audio.** The username is `source` and the password is the contents of the file:

```sh
ffmpeg -re -f lavfi -i "sine=frequency=440" \
  -c:a libmp3lame -b:a 128k -content_type audio/mpeg -f mp3 \
  "icecast://source:$(cat secrets/radio-source)@127.0.0.1:8000/radio.mp3"
```

**4. Listen.** Open `http://localhost:8000/radio.mp3` in a browser or VLC and you will hear the tone. To use a real encoder such as BUTT, see [Connect an encoder](/guide/connect-encoder).

### Check that it is healthy

::: code-group

```sh [Compose]
docker compose ps                 # STATUS should say "healthy" after about 15 seconds
docker compose logs quikcast      # look for "quikcast accepting connections"
docker compose exec quikcast curl -fsS http://127.0.0.1:9090/health/ready
```

```sh [docker run]
docker ps                         # STATUS should say "healthy" after about 15 seconds
docker logs quikcast              # look for "quikcast accepting connections"
docker exec quikcast curl -fsS http://127.0.0.1:9090/health/ready
```

:::

## Use your own config

The image starts with a small example config that has one mount at `/radio.mp3`. To change anything, put your own `quikcast.toml` and its `secrets/` folder in one directory and mount the **whole directory** over `/etc/quikcast`. Secret paths resolve relative to the config file, so the two must stay side by side.

```text
quikcast/
├── quikcast.toml
└── secrets/
    └── radio-source
```

Start from the image's own example, which already has the right addresses for a container:

```sh
docker run --rm --entrypoint cat ghcr.io/radioplatform/quikcast:latest \
  /etc/quikcast/quikcast.toml > quikcast.toml
```

Edit it, then check it **before** starting. `--check` reads every file the config mentions and reports problems without starting the server:

::: code-group

```sh [Compose]
docker compose run --rm quikcast --check
# /etc/quikcast/quikcast.toml: configuration ok
```

```sh [docker run]
docker run --rm -v "$PWD:/etc/quikcast:ro" ghcr.io/radioplatform/quikcast:latest --check
# /etc/quikcast/quikcast.toml: configuration ok
```

:::

Then run it with the whole directory mounted instead of just `secrets`:

::: code-group

```yaml [docker-compose.yml]
services:
  quikcast:
    image: ghcr.io/radioplatform/quikcast:latest
    restart: unless-stopped
    ports:
      - "8000:8000"
    volumes:
      - ./:/etc/quikcast:ro          # quikcast.toml and secrets/ side by side
    ulimits:
      nofile:
        soft: 65536
        hard: 65536
    stop_grace_period: 15s
```

```sh [docker run]
docker run -d --name quikcast --restart unless-stopped \
  --ulimit nofile=65536:65536 \
  -p 8000:8000 \
  -v "$PWD:/etc/quikcast:ro" \
  ghcr.io/radioplatform/quikcast:latest
```

:::

Every option is in the [configuration reference](/reference/configuration), and the [config generator](/reference/config-generator) builds a file for you.

::: warning Two settings must stay as they are in a container
- `listen = "0.0.0.0:8000"`. With the default `127.0.0.1`, Docker has nothing to forward to and the port looks open but never answers.
- `admin_listen = "127.0.0.1:9090"`. Quikcast refuses to start with an admin address that is not loopback. Do not publish port 9090.
:::

## Tags and updates

| Tag | What it is | Use it for |
| --- | --- | --- |
| `0.3.5` | Exactly that release, forever. | Production. |
| `0.3` | The newest patch release of 0.3. | Production, if you want fixes automatically. |
| `latest` | The newest stable release. | Trying it out. |

Pre-releases (such as `0.4.0-rc.1`) only get their exact tag, never `latest` or `0.3`. For the strictest pinning, use a digest: `ghcr.io/radioplatform/quikcast@sha256:...` (shown on the package page).

To update, pull the new image and recreate the container. Listeners reconnect after a short gap, so do it at a quiet time. If you use a fixed tag such as `0.3.5`, change it in your file first.

::: code-group

```sh [Compose]
docker compose pull
docker compose up -d
```

```sh [docker run]
docker pull ghcr.io/radioplatform/quikcast:0.3
docker rm -f quikcast
# ...then your original docker run command again
```

:::

Your config and secrets live outside the container, so nothing is lost. The container keeps no other state to back up. The one optional exception is [`rules_cache_dir`](/reference/configuration#rules-cache-dir): if you use lists loaded from a URL, mount a writable folder for it, for example `-v quikcast-lists:/var/lib/quikcast/lists`.

## Day to day

| Task | Compose | docker run |
| --- | --- | --- |
| Follow the logs | `docker compose logs -f` | `docker logs -f quikcast` |
| Apply config, secret or rule changes without a restart | `docker compose kill -s HUP quikcast` | `docker kill -s HUP quikcast` |
| Check a config change first | `docker compose run --rm quikcast --check` | `docker run --rm -v "$PWD:/etc/quikcast:ro" ghcr.io/radioplatform/quikcast:latest --check` |
| Look at health | `docker compose exec quikcast curl -fsS http://127.0.0.1:9090/health/ready` | `docker exec quikcast curl -fsS http://127.0.0.1:9090/health/ready` |
| See metrics | `docker compose exec quikcast curl -fsS http://127.0.0.1:9090/metrics` | `docker exec quikcast curl -fsS http://127.0.0.1:9090/metrics` |
| Stop cleanly | `docker compose stop` | `docker stop quikcast` |

To see more detail in the logs for a while, set `QUIKCAST_LOG=quikcast=debug` under `environment:` in Compose (or add `-e QUIKCAST_LOG=quikcast=debug` to `docker run`), then recreate the container.

Always run `--check` before `kill -s HUP`. If a reload has a mistake, Quikcast keeps the previous settings and logs why, but it is better not to find out on a live station. [What can be reloaded](/reference/configuration#what-can-be-reloaded) lists which settings need a full restart.

Logs go to Docker's log driver. If they grow without bound, set a limit. In Compose:

```yaml
    logging:
      driver: json-file
      options:
        max-size: 20m
        max-file: "5"
```

With `docker run`, add `--log-opt max-size=20m --log-opt max-file=5`.

## Behind a proxy, Traefik or Cloudflare

A proxy is the easiest way to get HTTPS. Point it at port 8000 and tell Quikcast which proxy addresses to trust, or every listener will appear to come from the proxy:

```toml
[trusted_proxies]
ips = ["172.16.0.0/12"]    # your Docker network
```

The right range depends on your setup; check it with `docker network inspect`. [HTTPS and proxies](/guide/https-and-proxies) has examples for nginx, Caddy, Cloudflare and Traefik. To terminate TLS inside Quikcast instead, add a `[tls]` table with certificate files under your mounted directory.

## Operator console and metrics

Turn the [operator console](/guide/operator-console) on in your config and open `/console` on the public address, for example `https://radio.example.com/console`. Use HTTPS if it is reachable from the internet. The admin address (`127.0.0.1:9090`) is inside the container and not reachable from the host, which is deliberate.

To scrape [Prometheus metrics](/guide/monitoring), run Prometheus in the container's network namespace instead of publishing the port:

```yaml
  prometheus:
    image: prom/prometheus
    network_mode: "service:quikcast"   # shares quikcast's localhost
```

Then the scrape target is `127.0.0.1:9090`, exactly as in the monitoring guide.

## Many listeners

Every connected listener uses one file descriptor, and Docker's default limit is often 1,024, which caps a station at about 1,000 listeners. That is why the examples above set `--ulimit nofile=65536:65536`. Keep it above [`limits.max_connections`](/reference/limits) (12,000 by default, which needs about 12,200). At startup Quikcast logs `open-file limit` with the result. If the limit is too low it reduces how many listeners it admits rather than failing mid-stream.

## Verify

Each image includes BuildKit provenance and an SBOM, and is scanned for fixable vulnerabilities before it is published. See them with:

```sh
docker buildx imagetools inspect ghcr.io/radioplatform/quikcast:0.3.5
```

## Troubleshooting

| What you see | Cause and fix |
| --- | --- |
| `secret: must contain 16..=512 bytes` | The password file is shorter than 16 bytes. Make a new one with `openssl rand -hex 16 > secrets/radio-source`. |
| `Permission denied` on a secret, or the container exits straight away | The container runs as user ID 1000 and cannot read the file. Run `chmod 644` on secret files and `chmod 755` on the folder, or `chown 1000:1000` them. |
| Port 8000 is open but nothing answers | `listen` is `127.0.0.1` inside the container. Set `listen = "0.0.0.0:8000"`. |
| `docker ps` says `unhealthy` | Run `docker logs quikcast`. The most common cause is a config error; fix it and check it with `--check`. |
| Startup fails with `admin_listen` not loopback | Keep `admin_listen = "127.0.0.1:9090"` and do not publish 9090. |
| The station stops accepting around 1,000 listeners | Raise the file limit: `--ulimit nofile=65536:65536`. |
| Every listener shows the same address | Add your proxy's network to `[trusted_proxies]`. |
| `manifest unknown` or `denied` when pulling | The tag does not exist (check spelling and the [package page](https://github.com/orgs/RadioPlatform/packages)), or the package is not public yet. |
| `exec format error` | The image does not match your CPU. Both x86_64 and arm64 are published; check that your Docker is not forcing `--platform` to the other one. |

For problems that are not about Docker, see [Troubleshooting](/guide/troubleshooting).
