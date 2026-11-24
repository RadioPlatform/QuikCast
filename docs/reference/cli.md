# Command line and signals

## Usage

```sh
quikcast [--config PATH] [--check]
quikcast [--config PATH] --explain --ip ADDRESS [--mount PATH] [--ua TEXT] [--country CC] [--asn N] [--source] [more visitor options]
```

| Option | Meaning |
|---|---|
| `--config PATH` | The configuration file to load. If omitted, the `QUIKCAST_CONFIG` environment variable is used. There is no default location. |
| `--check` | Load and fully validate the configuration, then exit without starting. Also accepted as the word `check-config`. |
| `--explain` | Show how the [rules file](/reference/rules) treats one visitor, then exit. See [below](#explain). |
| `-h`, `--help` | Show help and exit. |
| `-V`, `--version` | Show the version and exit. |

`--check` does everything startup does except open ports: it parses the file, reads every secret, list, certificate and database it mentions, and prepares all rules. It prints `<file>: configuration ok` and exits `0`, or prints the problem to standard error and exits `1`.

```sh
quikcast --config /etc/quikcast/quikcast.toml --check
```

## Explain {#explain}

`--explain` loads the configuration like `--check`, then runs the rules file for one imaginary visitor and prints every rule it reached, whether it matched, and the decision. Nothing is banned or logged.

| Option | Meaning |
|---|---|
| `--ip ADDRESS` | The visitor's address. Required. |
| `--mount PATH` | The mount requested. Default `/`. |
| `--ua TEXT` | The User-Agent. Default empty. |
| `--country CC`, `--asn N` | Use this country or ASN instead of looking the address up. `unknown` is accepted. |
| `--source` | Check the `source { }` section, as for an encoder, instead of the listener rules. |
| `--referer URL`, `--host NAME` | Send that `Referer` or `Host` header. |
| `--header "NAME: VALUE"` | Send any header. Repeat it for several. |
| `--query TEXT` | The query string, such as `token=abc`. |
| `--kind KIND` | `stream`, `hls` or `playlist`. Default `stream`. |
| `--rate N` | The value of `ip.rate(…)`. Default `1`. |
| `--ip-listeners N`, `--mount-listeners N`, `--server-listeners N` | Those counts. Default `0`. |
| `--time HH:MM`, `--day DAY` | The local time and weekday (`mon` … `sun`) in the rules file's timezone. Default: now. |

```sh
quikcast --config quikcast.toml --explain --ip 3.5.140.2 --ua "curl/8.4" --mount /radio.mp3
```

```text
ip 3.5.140.2  country KR  asn AS16509  mount /radio.mp3  ua "curl/8.4"
  no     allow staff        security.qc:7
  MATCH  deny  datacenters  security.qc:8
decision: deny by datacenters
```

Lists from URLs are used as currently cached in `rules_cache_dir`, or empty. `--explain` exits `0` whatever the decision, and `1` if the configuration does not load.

## Environment variables

| Variable | Meaning |
|---|---|
| `QUIKCAST_CONFIG` | Path to the configuration file, used when `--config` is not given. `--config` wins if both are set. |
| `QUIKCAST_LOG` | A [tracing filter](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) such as `quikcast=debug`. Overrides `log_filter` from the config. |

## Signals (Linux and macOS)

| Signal | What happens |
|---|---|
| `SIGHUP` | Reload the configuration. All or nothing: if anything is invalid the old configuration stays in force and the reason is logged. See [what can be reloaded](/reference/configuration#what-can-be-reloaded). |
| `SIGTERM`, `SIGINT` (Ctrl+C) | Graceful shutdown. Listeners stop accepting, connections are given `shutdown_timeout_ms` to finish, and then anything left is closed. |

On Windows only Ctrl+C is available, and the configuration cannot be reloaded without restarting.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success: a clean shutdown, or `--check` passed. |
| `1` | A configuration, startup or runtime error. The message is printed to standard error. |

## Standard output

Logs go to standard output. It must be a terminal, a pipe or a socket (such as the systemd journal), not a regular file. See [Monitoring](/guide/monitoring#logs).
