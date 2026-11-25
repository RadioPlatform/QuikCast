# Write security rules

The [access settings](/guide/access-control) cover simple blocklists and allow lists. When you need logic, such as "block curl, but not from home", "members stream only from Ghana", or "ban scrapers on sight", write a **rules file**. It is a short list of rules in a small, code-like language, with its own tests.

## 1. Create the file

```rust [security.qc]
// Name things once.
let office  = [10.0.0.0/8, 192.168.1.0/24]
let home    = [GH, NG, KE]
let hosting = [AS16509, AS14061, AS24940]

// First rule that matches decides.
staff:       allow when ip in office
datacenters: deny  when asn in hosting
curl_abroad: deny  when ua.starts("curl/") && country !in home

default allow
```

Point the configuration at it:

```toml
[access]
rules_file = "security.qc"
```

Check it, then reload:

```sh
quikcast --config quikcast.toml --check && kill -HUP "$(pidof quikcast)"
```

### How to read a rule

```rust
datacenters: deny when asn in hosting
└label─────┘ └action┘ └condition────┘
```

Read it without the label: *deny when the network is in `hosting`*. The label is optional and only names the rule, so logs, metrics and the API can say `deny by datacenters`. The listener just sees a plain `403 Forbidden`.

Rules run from top to bottom, and **the first rule whose condition is true decides**. Everything after it is skipped. If nothing matches, `default` decides.

| Visitor | `staff` | `datacenters` | `curl_abroad` | Result |
|---|---|---|---|---|
| 10.1.2.3, from the office | **match** | skipped | skipped | allowed by `staff` |
| An AWS server | no | **match** | skipped | refused by `datacenters` |
| curl from the US | no | no | **match** | refused by `curl_abroad` |
| curl from Ghana | no | no | no | allowed by default |

A label can't have the same name as a variable, which is why the rule for `office` is labelled `staff`.

## 2. Add tests

Tests sit in the same file and run whenever the rules load. A failing test stops a bad change from going live.

```rust
test allow { ip: 154.160.0.1, ua: "VLC/3.0.20", mount: "/radio.mp3" }
test deny datacenters { ip: 3.5.140.2, ua: "curl/8.4", mount: "/radio.mp3" }
test allow { ip: 10.1.2.3, ua: "curl/8.4", mount: "/radio.mp3" }
```

`--check` runs them, and so do startup and every reload. You can set `country:` and `asn:` in a test to try a rule without finding a real address from that place.

## 3. Ask why

To see how the rules treat a particular visitor:

```sh
quikcast --config quikcast.toml --explain --ip 3.5.140.2 --ua "curl/8.4" --mount /radio.mp3
```

```text
ip 3.5.140.2  country KR  asn AS16509  mount /radio.mp3  ua "curl/8.4"
  no     allow staff        security.qc:7
  MATCH  deny  datacenters  security.qc:8
decision: deny by datacenters
```

## Common recipes

### A members-only stream for one country

```rust
members_ghana_only: deny when mount == "/members.mp3" && country != GH
```

Combine it with [signed links](/guide/signed-urls) if members must also be logged in to your site.

### Keep out bots, except your own monitoring

```rust
let monitor = [198.51.100.20]
let bot     = ua.has(["python-requests", "Go-http-client", "scrapy"]) || ua.starts("curl/")

monitoring: allow when ip in monitor
block_bots: deny  when bot
```

### Ban scrapers on sight

```rust
let scrapers = load("lists/scrapers.txt")

block_scrapers: ban 6h when ip in scrapers
```

A ban refuses the address for six hours across every stream and disconnects it if it is already listening. Bans are held in memory and listed at [`/api/bans`](/reference/management-api#listener-bans-and-link-revocation).

### Try a rule before enforcing it

```rust
would_block_hosting: log when asn in hosting
```

`log` only records hits. Watch them at `/api/rules`, then change `log` to `deny` when you are happy.

### Use a blocklist from the internet

```rust
let feed = load("https://lists.example.com/blocked.txt", every: 1h)

blocklist: deny when ip in feed
```

Quikcast downloads it in the background and never makes a listener wait. If the download fails, or the new version looks wrong (much smaller than before), it keeps the last good copy. Set `rules_cache_dir` so the list is available straight after a restart:

```toml
[access]
rules_file = "security.qc"
rules_cache_dir = "/var/lib/quikcast/lists"
```

### Keep lists of networks, countries or bots in files

IP lists are not the only kind. Add `as:` to load networks (ASNs), countries or text such as user agents from a file or a URL:

```rust
let hosting = load("lists/hosting-asns.txt", as: "asn")
let allowed = load("lists/countries.txt",    as: "country")
let bad_ua  = load("https://lists.example.com/bad-agents.txt", as: "text", every: 6h)

datacenters: deny when asn in hosting
abroad:      deny when country !in allowed
bots:        deny when ua.has(bad_ua)
```

Each file has one entry per line: `AS16509` for an ASN, `GH` for a country, and a piece of text such as `python-requests` for a user agent. A text line is matched anywhere in the user agent with `has`, at the start with `starts` and at the end with `ends`. See [List types](/reference/rules#list-types) for the rules and limits.

### Stop other sites embedding your stream

```rust
// Plays straight from a player send no Referer and stay allowed.
hotlink: deny when referer != "" && !referer.starts("https://myradio.com")
```

### A stream only your app can play

```rust
app_only: deny when mount == "/app.mp3" && header("x-app-key") != "s3cret-app-key"
```

The app sends `X-App-Key: s3cret-app-key` with its request. Anyone who copies the stream URL without the header is refused.

### Catch reconnect loops and stream hoarders

```rust
hammering: ban 1h when ip.rate(1m) > 30     // 30+ connections a minute from one address
hoarder:   deny   when ip.listeners >= 2    // already holding two streams
```

### Keep room for your home audience

```rust
let home = [GH, NG]

home_first: deny when mount.listeners > 800 && country !in home
```

When the stream passes 800 listeners, new listeners from abroad are refused, so the remaining slots go to listeners at home.

### Send listeners abroad to another stream

```rust
let home = [GH]

international: send "/international.mp3" when mount == "/radio.mp3" && country !in home
```

Listeners outside Ghana who open `/radio.mp3` are redirected to `/international.mp3`, for example a version without local adverts, instead of being refused.

### Cap how long people listen

```rust
abroad_2h: limit 2h when country !in home
```

`limit` never refuses anyone. It ends the session after two hours, and the player has to reconnect. Rules below it still run, so a later `deny` still refuses.

### Run a stream on a schedule

```rust
timezone +00:00

late_show: deny when mount == "/late.mp3" && !time.between(22:00, 02:00)
weekdays:  deny when mount == "/weekday.mp3" && day in ["sat", "sun"]
```

### Lock down encoders

```rust
source {
  studio_only: deny when ip !in office
}
```

## Good habits

- **Allow your own addresses first**, so a mistake further down cannot lock you out.
- **Write a test for each rule** that refuses people, and one for a normal listener.
- **Remember the order**: TOML `[access]` rules run before the rules file. An `allow` here cannot let in someone the TOML rules block.
- **Rules are checked when someone connects.** After a reload, people already listening are not re-checked. Use a [ban with `kick`](/reference/management-api#listener-bans-and-link-revocation) to remove someone right away.

The full language, every field and every limit are in the [rules language reference](/reference/rules).
