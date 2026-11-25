# Rules language

The complete reference for rules files. For a walkthrough, start with [Write security rules](/guide/rules).

A rules file is a list of rules, read from top to bottom. Each rule is one action and one condition. The first rule that matches decides what happens to the visitor.

```rust
// Name the values once, then use them in rules.
let office  = [10.0.0.0/8, 192.168.1.0/24]   // our own networks
let home    = [GH, NG, KE]                   // countries we serve
let hosting = [AS16509, AS14061]             // AWS and DigitalOcean networks

// Checked top to bottom; the first rule that matches decides.
staff:       allow when ip in office                                  // the office always gets in
datacenters: deny  when asn in hosting                                // refuse servers in hosting networks
curl_abroad: deny  when ua.starts("curl/") && country !in home        // refuse curl from outside home

default allow                                                          // nobody matched: let them listen
```

Turn it on in the configuration:

```toml
[access]
rules_file = "security.qc"   # path to the rules file, relative to this config file
```

## Where rules run

For a **listener** (a stream, playlist or HLS request), checks run in this order:

1. Runtime bans from the [management API](/reference/management-api#listener-bans-and-link-revocation)
2. [`[access]`](/reference/configuration#access) and `[mounts.access]` from the TOML configuration
3. **The rules file**
4. [Signed links](/guide/signed-urls), when the mount needs them
5. `listeners_per_ip`, then the mount and server listener limits

For an **encoder**, the `source { }` section runs after the mount's `source_access` and before the password check.

Rules are checked once, when a visitor connects. Reloading never disconnects anyone. A refusal is the same plain `403 Forbidden` as every other rule; the rule's label goes to logs, metrics and [`/api/rules`](/reference/management-api#get-api-rules), never to the visitor.

## Comments

`//` starts a comment that runs to the end of the line.

## Rules

A rule is an action and a condition, with an optional label in front:

```rust
// The three parts of a rule:
label: deny when asn in hosting
// └tag─┘ └action┘ └condition───┘
```

Read it without the label: *deny when the network is in `hosting`*. The label only names the rule, so you can find it in logs, [`/api/rules`](/reference/management-api#get-api-rules), `--explain` and tests. The visitor never sees it.

```rust
allow                when <condition>   // let the visitor through and stop checking
deny                 when <condition>   // refuse with 403 and stop checking
ban 6h               when <condition>   // refuse, ban the address for 6 hours, kick its listeners
send "/other.mp3"    when <condition>   // redirect the listener to another mount and stop checking
limit 2h             when <condition>   // cap the session at 2 hours, then keep checking
log                  when <condition>   // only record a hit, then keep checking
my_label:  deny      when <condition>   // any rule can carry a label to name it
```

| Action | What it does |
|---|---|
| `allow` | Lets the visitor through these rules. Later rules are skipped. Signed links and limits still apply. |
| `deny` | Refuses with `403`. |
| `ban D` | Refuses with `403`, bans the visitor's address for `D` (from `1s` to `30d`) and disconnects that address's current listeners. |
| `send "/mount"` | Answers `302 Found` with `Location: /mount`, so the player moves to that mount (for example an international version of the stream). The requested mount must exist; a request for a missing mount is a `404` before any rule runs. Make sure the target mount does not send listeners back. |
| `limit D` | Lets the rules carry on, and if the visitor is admitted, ends the session after `D` (from `1m` to `7d`). When several `limit` rules match, the shortest wins, and a mount's own `max_listener_duration` still applies if it is shorter. Continuous streams only: HLS has no sessions to end. |
| `log` | Records a hit (in metrics, `/api/rules` and the debug log) and carries on to the next rule. Use it to try a rule on real traffic before enforcing it. |

`allow`, `deny`, `ban` and `send` decide and stop the rules. `limit` and `log` never decide; checking continues with the next rule. `ban`, `send` and `limit` are not allowed in `source { }`.

### Labels

- **Optional.** A rule without a label is shown by its line, as in `deny by line 12`.
- **Same pattern as [`let`](#let) names:** lowercase letters, digits and `_`, starting with a letter or `_`, at most 64 characters, no quotes. `curl_abroad:` is fine; `curl abroad:`, `Curl:` and `2fast:` are errors.
- **Unique**, and never the same as a variable or a field. `let office = …` followed by `office: allow …` is an error, so a label can never be mistaken for a value. Name rules after what they do: `staff`, `block_datacenters`.

### `default`

```rust
default deny   // refuse anyone no rule allowed (without this line, they are allowed)
```

What happens when no rule decided. `allow` if omitted. At most one per section, after its last rule.

### `timezone`

```rust
timezone +01:00   // `time` and `day` use UTC+1 instead of UTC
```

The UTC offset that [`time` and `day`](#time-and-day) use, from `-14:00` to `+14:00`. UTC if omitted. At most once per file, outside `source { }`. It is a fixed offset with no daylight saving changes, so for a place that changes its clocks, update it twice a year.

## Values

| Kind | Examples |
|---|---|
| IP address or range | `203.0.113.7`, `203.0.113.0/24`, `2001:db8::/32` |
| Country | `GH`, `NG`, `XK` (two capital letters, [ISO 3166-1](https://en.wikipedia.org/wiki/ISO_3166-1_alpha-2)) |
| ASN | `AS16509` |
| String | `"curl/"`, `"/radio.mp3"` (escapes: `\"` `\\` `\n` `\t`; at most 256 bytes) |
| Duration | `30s`, `10m`, `6h`, `7d` |
| Time of day | `22:00`, `07:30` (24-hour, two digits each) |
| Number | `50` |
| Boolean | `true`, `false` |
| Unknown | `unknown`: a country or ASN the database does not know |
| List | `[GH, NG, KE]`. Every item must be the same kind. |

## `let`

Name a value once and use it anywhere below:

```rust
let home     = [GH, NG, KE]                       // a list of countries: use with `country in home`
let members  = "/members.mp3"                     // a single value: use with `mount == members`
let bot      = ua.has(["python-requests", "Go-http-client"]) || ua.starts("curl/")   // a condition: use as `deny when bot`
let blocked  = load("lists/blocked.txt")          // an IP list from a file: use with `ip in blocked`
let hosting  = load("lists/asns.txt", as: "asn")      // an ASN list: use with `asn in hosting`
let allowed  = load("lists/countries.txt", as: "country")   // a country list: use with `country in allowed`
let bad_ua   = load("lists/agents.txt", as: "text")   // a text list: use with `ua.has(bad_ua)`
```

Names start with a lowercase letter or `_`, then letters, digits or `_`. A name must be defined before it is used, cannot be defined twice, and cannot be a field name or keyword. A `let` holding a condition can be used wherever a condition can: `block_bots: deny when bot`. A name cannot also be used as a rule's label.

## Fields

### Who is asking

| Field | Kind | Value |
|---|---|---|
| `ip` | IP | The visitor's address, after [`trusted_proxies`](/guide/https-and-proxies#real-listener-addresses) |
| `country` | Country | From the GeoIP database. `unknown` for private and unlisted addresses. |
| `asn` | ASN | From the ASN database. `unknown` for private and unlisted addresses. |

Country and ASN are only looked up when a rule that is reached needs them, at most once per request.

### What they asked for

| Field | Kind | Value |
|---|---|---|
| `mount` | Text | The mount path. For HLS, the stream path such as `/hls/members`. For a playlist, the mount it points at. |
| `kind` | Text | `"stream"` (a continuous stream), `"hls"`, `"playlist"` (`.m3u` / `.pls`), or `"source"` in `source { }` |
| `ua` | Text | The `User-Agent` header |
| `referer` | Text | The `Referer` header: the page that embedded or linked the stream |
| `host` | Text | The `Host` header without its port, as the client sent it (normally lowercase) |
| `header("name")` | Text | Any request header, such as `header("x-app-key")`. The name is not case-sensitive. |
| `query("name")` | Text | A query-string parameter, such as `query("token")` for `?token=abc`. Compared as sent, without decoding `%XX`. |

A missing header or parameter is `""`. A header that is sent several times gives its first value.

```rust
// Only our own website may embed the stream; direct plays (no Referer) are fine.
hotlink:  deny when referer != "" && !referer.starts("https://myradio.com")

// The app stream needs our app's key in a header.
app_only: deny when mount == "/app.mp3" && header("x-app-key") != "s3cret-app-key"

// HLS needs a token in the URL.
no_token: deny when kind == "hls" && query("token") == ""
```

### What the visitor is doing, and how busy the server is

| Field | Kind | Value |
|---|---|---|
| `ip.rate(window)` | Number | Connections from this address in the last `window` (from `10s` to `1h`), this one included. IPv6 addresses share one count per /64. |
| `ip.listeners` | Number | Streams this address is already listening to, across every mount. |
| `mount.listeners` | Number | Listeners on the requested mount right now (continuous streams; `0` for HLS). |
| `server.listeners` | Number | Listeners on the whole server right now. |

```rust
// More than 30 connections a minute from one address: a reconnect loop or a scraper.
hammering:  ban 1h when ip.rate(1m) > 30

// One address may hold at most two streams.
hoarder:    deny when ip.listeners >= 2

// When the stream is nearly full, keep the last slots for listeners at home.
home_first: deny when mount.listeners > 800 && country !in home
```

`ip.rate` and `ip.listeners` are listener values, so they are not available in `source { }`. Counting only happens when a rule uses them: a file without `ip.rate` keeps no rate counters. The counters hold up to 100,000 addresses; when full, a new address counts as `1` rather than being refused.

### Time and day

| Field | Kind | Value |
|---|---|---|
| `time` | Time | The time of day, in the file's [`timezone`](#timezone) |
| `day` | Text | `"mon"`, `"tue"`, `"wed"`, `"thu"`, `"fri"`, `"sat"` or `"sun"`, in the file's timezone |

```rust
timezone +00:00

// The late show plays from 22:00 to 02:00 only.
late_show:   deny when mount == "/late.mp3" && !time.between(22:00, 02:00)

// The weekday stream is off at weekends.
weekdays:    deny when mount == "/weekday.mp3" && day in ["sat", "sun"]
```

`time.between(start, end)` includes the start and excludes the end, and wraps past midnight when the end is earlier than the start, as above.

## Conditions

| Condition | True when |
|---|---|
| `ip == 203.0.113.0/24` | The address is in that range |
| `ip in office` | The address is in any range of the list |
| `country == GH`, `asn == AS16509` | It is that country or network |
| `country in home` | It is one of the list |
| `country == unknown` | The database does not know the address |
| `ua == "VLC/3.0.20"`, `mount == "/radio.mp3"`, `kind == "hls"` | Exact match (case-sensitive) |
| `mount in ["/a.mp3", "/b.mp3"]`, `day in ["sat", "sun"]` | Exactly one of the list |
| `ua.has("curl")`, `referer.has("myradio")` | Contains the text |
| `ua.starts("curl/")`, `mount.starts("/hls/")` | Starts with the text |
| `mount.ends(".aac")` | Ends with the text |
| `ua.has(["curl", "wget"])` | Contains any item of the list (`starts` and `ends` take lists too) |
| `ip.rate(1m) > 30`, `mount.listeners >= 800` | Number comparison: `==` `!=` `>` `>=` `<` `<=` |
| `time.between(22:00, 02:00)` | The time of day is in that range |

`has`, `starts` and `ends` work on every text field. `kind` and `day` only accept their listed values, so a typo such as `kind == "HLS"` is an error when the file loads.

Every comparison also has a negated form: `!=` and `!in`. Combine conditions with `&&` (and), `||` (or), `!` (not) and parentheses. `!` binds tightest, then comparisons, then `&&`, then `||`.

**Unknown addresses.** When the country or ASN is `unknown`, `in` and `==` are false, and `!in` and `!=` are true. So `deny when country !in home` refuses addresses with no known country. If the database itself is damaged, the request is refused.

## Lists from files

```rust
// Read lists/blocked.txt (next to the rules file) as a list of IP addresses and ranges.
let blocked = load("lists/blocked.txt")

block_listed: deny when ip in blocked   // refuse anyone on the list
```

A path is relative to the rules file and must stay inside the rules file's folder: sub-folders such as `lists/blocked.txt` are fine, but `../blocked.txt`, an absolute path elsewhere, or a symlink that leads out of the folder is refused when the file loads. The file is read at startup and on every reload. One IP address or range per line; blank lines are ignored, and anything after `#` or `;` is a comment. Any other line is an error that names the file and line. At most 1,000,000 entries and 16 MiB.

## List types

`load()` reads IP addresses unless you say otherwise. Add `as:` to load another kind of list, from a file or from a URL:

```rust
let hosting = load("lists/asns.txt",      as: "asn")       // networks
let allowed = load("lists/countries.txt", as: "country")   // countries
let bad_ua  = load("lists/agents.txt",    as: "text")      // pieces of a User-Agent (or any text)

datacenters: deny when asn in hosting
abroad:      deny when country !in allowed
bots:        deny when ua.has(bad_ua)
```

| `as:` | One entry per line | Use it with |
|---|---|---|
| `"ip"` (default) | `203.0.113.7` or `203.0.113.0/24` | `ip in list` |
| `"asn"` | `AS16509` or `16509` | `asn in list` |
| `"country"` | `GH` (any case) | `country in list` |
| `"text"` | The whole line, as written | `ua.has(list)`, `ua.starts(list)`, `ua.ends(list)`, `ua in list`, and the same on `mount`, `referer`, `host`, `header(...)` and `query(...)` |

- **Comments.** In IP, ASN and country files, anything after `#` or `;` is ignored, as is a blank line. In **text** files, only a line that **starts** with `#` is a comment, because user agents contain `;`. Spaces at the ends of a text line are trimmed.
- **Strict.** A line that is not valid for the type is an error naming the file and line. Country codes must be real ISO 3166-1 codes. Duplicates are removed.
- **Limits.** ASN and country lists hold up to 1,000,000 entries like IP lists. Text lists hold up to **10,000** entries of at most 256 bytes each, because every entry is compared with the visitor on each check.
- **A list only fits its own field.** `ip in hosting` or `ua.has(hosting)` is an error when the file loads, with a message saying what the list holds. A text list cannot be used with `kind` or `day`.
- **The same behaviour as IP lists** for everything else: [lists from URLs](#lists-from-urls) with `every`, `token_file`, `max_drop` and caching, reload handling, and an empty list matching nothing.

## Lists from URLs

```rust
// A public blocklist, checked for a new version every hour.
let feed = load("https://lists.example.com/blocked.txt", every: 1h)

// A private list: checked every 15 minutes, sent with a token, and a new
// version is refused if it has more than 20 % fewer entries than the current one.
let partners = load("https://lists.example.com/partners.txt",
                    every: 15m, token_file: "secrets/lists-token", max_drop: 20)

block_feed: deny when ip in feed   // refuse anyone on the downloaded blocklist
```

| Option | Default | Meaning |
|---|---|---|
| `as` | `"ip"` | What the list holds: `"ip"`, `"asn"`, `"country"` or `"text"`. See [List types](#list-types). |
| `every` | `1h` | How often to check for a new version, `5m` to `7d`. Each check is spread by up to ±10 %. |
| `token_file` | none | A file holding a token, sent as `Authorization: Bearer <token>`. Never sent to a different host after a redirect. |
| `max_drop` | `50` | Refuse a new version that has more than this percentage fewer entries than the current one. `100` turns the guard off. |

How a remote list behaves:

- **It never slows a request.** A background task downloads lists. Requests only read the copy already in memory, which is replaced in one step.
- **It keeps the last good copy.** A failed download, a status other than `200` or `304`, a body over 16 MiB or any invalid line leaves the current copy in place. The failure is logged and counted, and the next attempt is in at most 5 minutes.
- **It refuses sudden shrinks.** See `max_drop`.
- **It is HTTPS only.** At most 3 redirects, and every server it connects to must have a public address, so a list URL cannot reach your private network.
- **It asks before it downloads.** `ETag` and `Last-Modified` are sent back, so an unchanged list costs one small request.
- **It survives restarts** when [`rules_cache_dir`](/reference/configuration#rules-cache-dir) is set: the last good copy is saved there and used immediately at startup. Without it, the list starts empty and fills a few seconds after startup.
- **It carries over on reload.** A list with the same URL and options keeps its data.

**An empty or not-yet-loaded list matches nothing.** `ip in list` is false and `ip !in list` is true, and the same goes for ASN, country and text lists. A blocklist therefore lets traffic through until it loads, and `deny when ip !in partners` refuses everyone until it loads. Write rules with that in mind.

## Encoder rules

Rules for encoders go in a `source` section. The same fields are available; `mount` is the mount being broadcast to. `ban` is not allowed.

```rust
let office = [10.0.0.0/8]   // the studio network

source {   // these rules apply to encoders, not listeners
  studio_only: deny when mount == "/radio.mp3" && ip !in office   // only the studio may broadcast to /radio.mp3
  default allow                                                    // other mounts: any address (password still required)
}
```

The encoder still needs its password.

## Tests

```rust
// A normal listener in Ghana using VLC must be allowed (by any rule or the default).
test allow { ip: 154.160.0.1, ua: "VLC/3.0.20", mount: "/radio.mp3" }

// curl from an AWS address must be refused, and by the rule labelled `datacenters`.
test deny datacenters { ip: 3.5.140.2, ua: "curl/8.4", mount: "/radio.mp3" }

// This address must be banned by the rule labelled `scrapers`.
test ban scrapers { ip: 198.51.100.7, mount: "/radio.mp3" }

// Pretend the address is in Ghana with no known network, instead of looking it up.
test allow { ip: 203.0.113.9, country: GH, asn: unknown, mount: "/members.mp3" }

// Embedding from another site must be refused.
test deny hotlink { ip: 154.160.0.1, mount: "/radio.mp3", referer: "https://elsewhere.example/" }

// The 31st connection in a minute is banned.
test ban hammering { ip: 154.160.0.1, mount: "/radio.mp3", rate: 31 }

// A listener abroad is sent to the international stream by the rule labelled `international`.
test send international { ip: 3.5.140.2, mount: "/radio.mp3" }

// The late show is closed at noon and open at 23:30.
test deny late_show { ip: 154.160.0.1, mount: "/late.mp3", time: 12:00 }
test allow { ip: 154.160.0.1, mount: "/late.mp3", time: 23:30, day: "sat" }

// An encoder from outside the studio must be refused by the `studio_only` source rule.
test source deny studio_only { ip: 198.51.100.1, mount: "/radio.mp3" }
```

Tests run at startup, with `--check`, and on every reload. If one fails, Quikcast refuses to start, or a reload keeps the previous rules, and the message names the test's line.

- `allow`, `deny`, `ban` or `send` checks the decision; a label after it also checks which rule decided. `deny` without a label also accepts a ban.
- `ip` and `mount` are required. Everything else is optional:

| Test field | Sets | Default |
|---|---|---|
| `ua`, `referer`, `host` | That header | not sent |
| `header: "name: value"` | Any header; repeat the field for several | none |
| `query: "a=1&token=x"` | The query string | empty |
| `kind` | `"stream"`, `"hls"` or `"playlist"` | `"stream"` (`"source"` in `test source`) |
| `country`, `asn` | The lookup result; `unknown` is allowed | looked up in the configured databases |
| `rate` | `ip.rate(…)` for every window | `1` |
| `ip_listeners`, `mount_listeners`, `server_listeners` | Those counts | `0` |
| `time`, `day` | The local time and weekday | `12:00`, `"mon"` |

- Lists from URLs are treated as empty in tests, so a test never depends on the network. Check those rules with [`--explain`](/reference/cli#explain).

## Limits

| What | Limit |
|---|---|
| Rules file size | 1 MiB |
| Rules, in total | 1,000 |
| `let` names | 1,000 |
| Tests | 500 |
| Nesting depth of a condition | 32 |
| Items in an inline list | 10,000 |
| Lists loaded with `load` | 64, of which 32 from URLs |
| Different `ip.rate()` windows | 8 |
| Entries per list | 1,000,000 |
| Entries per text list | 10,000 |

Anything over a limit is an error when the file loads.

## Errors

The rules file is checked completely when it loads: syntax, names, kinds of values, limits and tests. Any error stops startup, or makes a reload keep the previous rules. Errors give the file, line and column. For example, this rule compares a country with a string instead of a country code:

```rust
let home = [GH, NG]

wrong: deny when country != "GH"   // mistake: "GH" in quotes is text, not a country; write GH
```

Loading it fails with:

```text
security.qc:3:26: country is compared with a string; write a country code such as GH, a list of them, or `unknown`
```

## Performance

The file is compiled once when it loads. Checking a visitor walks the compiled rules without allocating memory, and stops at the first decision. A 20-rule file takes about half a microsecond. Counters such as `ip.rate` and `ip.listeners` are only kept when a rule uses them. An IP lookup in a list of any size takes about 50 ns, and ASN and country lists are looked up the same way. Text lists are compared entry by entry, so keep them to a few thousand lines. Without `rules_file`, none of this runs.
