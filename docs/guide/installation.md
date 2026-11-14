# Install

Two ways to get the same single program, `quikcast`. The console and the country database are built in, so there is nothing else to install.

## Install script (recommended)

One command installs the `quikcast` program and the `qc` helper into `/usr/local/bin`, so you can run `quikcast` from anywhere:

```sh
curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh
quikcast --version
```

The script checks that your system is supported, verifies the download against its published SHA-256 checksum, and refuses to install if it does not match. Run it again at any time to update.

To also run Quikcast as a background service that starts on boot, add `--service`:

```sh
curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh -s -- --service
```

That creates a `quikcast` system user, a starter configuration in `/etc/quikcast/quikcast.toml` with a generated encoder password in `/etc/quikcast/secrets/radio-source`, and a systemd service, then starts it. An existing configuration is never overwritten. The server listens on `127.0.0.1:8000` until you change `listen`.

| Option | What it does |
|---|---|
| `--version X.Y.Z` | Install a specific version instead of the latest. |
| `--service` | Set up the systemd service and starter configuration (needs systemd and root). |
| `--prefix DIR` | Install into `DIR` instead of `/usr/local/bin`. |
| `--restart` | Restart the service after installing. |

::: tip Linux requirements
Linux x86_64 or arm64 with glibc 2.35 or newer, such as Ubuntu 22.04 or later. The script needs `curl` (or `wget`) and `tar`, and uses `sudo` when it must write to a protected folder.
:::

## Keep it up to date with `qc`

`qc` is installed next to `quikcast`:

| Command | What it does |
|---|---|
| `qc update` | Install the latest version. Your running station keeps playing until you restart it. |
| `qc update --restart` | Update and restart the service. |
| `qc rollback` | Go back to the previous version. |
| `qc version` | Show the installed and the latest version. |
| `qc check [CONFIG]` | Validate a configuration (default `/etc/quikcast/quikcast.toml`). |
| `qc status`, `start`, `stop`, `restart` | Control the service. |
| `qc reload` | Apply configuration changes without dropping listeners. |
| `qc logs [-f]` | Show the service log. |
| `qc uninstall [--purge]` | Remove Quikcast. `--purge` also deletes `/etc/quikcast`. |

An update replaces the program file but does not restart a running server, because a restart disconnects listeners. Apply it with `qc restart` when you are ready, or [drain first](/guide/production#restarting-without-dropping-listeners).

## Docker

The repository includes a `Dockerfile` and a `docker-compose.yml` for local trials and for platforms such as Dokploy.

```sh
git clone https://github.com/RadioPlatform/QuikCast.git
cd QuikCast

# Create the encoder password the Docker config expects
mkdir -p secrets.docker
openssl rand -hex 16 | tr -d '\n' > secrets.docker/radio-source
chmod 644 secrets.docker/radio-source

docker compose up --build
```

The container runs as a non-root user, so the secret file must be readable by others (`chmod 644`). The streaming port `8000` is published. The admin port `9090` stays inside the container on purpose; check health from inside it:

```sh
docker compose exec quikcast curl -fsS http://127.0.0.1:9090/health/live
```

Inside Docker the config must set `listen = "0.0.0.0:8000"`, which `config/quikcast.docker.toml` already does. More on running containers in the [production checklist](/guide/production).

## Check your install

Write a small config and let Quikcast validate it without starting:

```sh
quikcast --config quikcast.toml --check
```

It prints `configuration ok` when all is well. The [quickstart](/guide/quickstart) walks through the file.
