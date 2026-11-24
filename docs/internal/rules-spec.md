# Rules language: design spec

Status: stages 1 and 2, implemented in `src/rules/`. User-facing reference: `docs/reference/rules.md`.
This file records the decisions and the reasons behind them, for whoever changes the language next.

## Goal

Let operators express access logic that the flat `[access]` TOML lists cannot ("deny curl unless it
comes from home countries", "members stream only from GH") in a separate file, written in a tiny
code-like language, with tests and a trace tool, without costing measurable performance.

## Non-goals (stage 1)

- General programming: no loops, recursion, user functions, assignment, arithmetic, I/O at run time.
- Regex. It needs a dependency and some patterns backtrack badly. `has` / `starts` / `ends` cover
  User-Agent matching.
- Per-ASN listener caps, full timezone database (daylight saving), regex.
- Replacing `[access]`. TOML rules keep working and run first.

## Shape

A file is a flat, ordered list of rules. Each rule is one action and one boolean condition. First
decisive match wins. This is the HAProxy / nftables / Cloudflare-rules shape, chosen because:

1. One line is one complete decision, so a reviewer can audit a rule without tracing control flow.
2. The server can count hits per rule, name the rule that decided, and test decisions.
3. Evaluation is trivially bounded: every node is visited at most once per request.

## Grammar

```text
file       = { item } ;
item       = let | rule | default | source | test ;
let        = "let" IDENT "=" value ;
rule       = [ IDENT ":" ] action "when" expr ;
action     = "allow" | "deny" | "log" | "ban" DURATION ;
default    = "default" ( "allow" | "deny" ) ;
source     = "source" "{" { let | rule | default } "}" ;
test       = "test" [ "source" ] expect "{" field { "," field } [ "," ] "}" ;
expect     = ( "allow" | "deny" | "ban" ) [ IDENT ] ;
field      = IDENT ":" literal ;

value      = list | load | expr ;
list       = "[" [ literal { "," literal } [ "," ] ] "]" ;
load       = "load" "(" STRING { "," IDENT ":" literal } ")" ;

expr       = and { "||" and } ;
and        = unary { "&&" unary } ;
unary      = "!" unary | compare ;
compare    = operand [ ( "==" | "!=" | "in" | "!in" ) operand ] ;
operand    = "(" expr ")" | call | IDENT | literal | list ;
call       = IDENT "." IDENT "(" operand ")" ;
literal    = STRING | NUMBER | DURATION | IP | CIDR | COUNTRY | ASN
           | "unknown" | "true" | "false" ;
```

Lexing: `//` comments. Words are runs of `[A-Za-z0-9_:./]`; a word that parses as an IP or CIDR is
one; otherwise it is cut at the first `.` or `:` so `ua.has` and `every:1h` lex as expected.
`AS123` is an ASN, two capital letters a country (validated against ISO 3166-1 + XK), `\d+[smhd]`
a duration, other lowercase words identifiers or keywords. Strings: double quotes, escapes
`\" \\ \n \t`, at most 256 bytes, no control characters.

## Types

`bool`, `string`, `ip` (CIDR; a bare address is a /32 or /128), `country`, `asn`, `duration`,
`number`, and sets of `ip`, `country`, `asn`, `string`. Lists are homogeneous. Everything is
checked at load; there are no run-time type errors.

Request fields: `ip`, `asn`, `country`, `ua`, `mount`. `ua` is `""` when absent. `mount` is the mount
path; for HLS it is the stream path (`/hls/<name>`), for playlists the mount they point at.

| Left | Operators | Right |
|---|---|---|
| `ip` | `==` `!=` | ip literal (CIDR contains) |
| `ip` | `in` `!in` | ip set |
| `country` / `asn` | `==` `!=` | literal or `unknown` |
| `country` / `asn` | `in` `!in` | set of that type |
| `ua` / `mount` | `==` `!=` | string |
| `ua` / `mount` | `in` `!in` | string set (exact) |
| `ua` / `mount` | `.has` `.starts` `.ends` | string or string set (any) |

Unknown country/ASN (private, unlisted): `in` is false, `!in` true, `== X` false, `!= X` true,
`== unknown` true. A database lookup *error* makes the whole decision `deny` (fails closed, like TOML).

`let` binds a set, a scalar literal, or a boolean expression (expanded at compile time, like an ACL).
Names must be defined before use, are never redefined, and cannot shadow fields or keywords.

## Semantics

- Listener order: runtime ban → `[access]` TOML → **rules** → signed link → `listeners_per_ip` → capacity.
- Encoder order: drain → `source_access` → **`source { }` rules** → password.
- Rules run top to bottom. `log` records a hit and continues. The first `allow`, `deny` or `ban`
  decides. If none matches, `default` decides (`allow` when omitted).
- Rules carry an optional `label:` in front (same pattern as `let` names, at most 64). It was a
  quoted string after the action at first; in that position it read as part of the logic, so it
  moved to the front and lost its quotes. Quotes now only ever mean literal text. A label may not
  equal a `let` name, a field or a keyword. Unlabelled rules are shown as `line N`.
- `ban D` bans the client address for D (1s..30d), kicks that address's current listeners and refuses
  with 403. If the ban table is full the request is still refused and a warning logged.
- A rules-file refusal is the same `403 Forbidden` as every other rule. Labels reach logs,
  metrics, `/api/rules` and `explain`, never the client.
- `source { }` allows `allow`, `deny`, `log`; `ban` is a load error there.
- Rules are evaluated once at connection time. Reloading never disconnects anyone.

## Lists

`load("path")`: relative to the rules file; re-read on every reload; any bad line is a load error.

`load("https://…", every: 1h, token_file: "…", max_drop: 50)`:

- Fetched by one background task, never on a request. Lookups read an `ArcSwap` snapshot.
- HTTPS only; at most 3 redirects; every hop must resolve to a public address; final URL HTTPS.
- 10 s connect/headers, 30 s body, 16 MiB body, 1,000,000 entries.
- `ETag` / `Last-Modified` → conditional requests; `304` costs nothing.
- `every`: 5m..7d, default 1h, ±10 % jitter. After a failure, retry in `min(every, 5m)`.
- A bad download (status, size, any invalid line) is rejected; the previous copy stays.
- `max_drop` (0..100, default 50): a download with fewer than `old × (1 − max_drop/100)` entries is
  rejected and logged. `100` disables the guard.
- Optional `token_file`: sent as `Authorization: Bearer`, dropped on cross-origin redirects.
- With `[access] rules_cache_dir`, the last good copy is written there and read at startup. Without
  it a remote list starts empty and fills on the first fetch (seconds after start).
- An empty or not-yet-loaded list contains nothing: `ip in list` is false, `ip !in list` true. So
  blocklists fail open until loaded and `deny when ip !in partners` fails closed.
- On reload, a remote list with the same URL and options keeps its data and fetch state.

Accepted line format: optional comment after `#` or `;`, then the first whitespace-separated token
is an IP or CIDR. Blank lines ignored. Stored as merged, sorted ranges (`u32` / `u128` pairs) with
binary search: ~0.1 µs per lookup, ~16 B (v4) / 32 B (v6) per range.

## Stage 2

Added because stage 1 could only ask *who* the visitor is:

- **Request fields:** `referer`, `host` (port stripped), `kind` (`stream`/`hls`/`playlist`/`source`),
  `header("name")`, `query("name")` (raw, first value). All text; `kind` and `day` values are checked
  at load. User-Agent, Referer and Host are cached per request after the first lookup.
- **Numbers:** `ip.rate(window)` (sliding-window estimate per address and window, IPv6 per /64,
  100k entries, fail open when full, only kept when a rule uses it; listener scope only),
  `ip.listeners` (the per-address limiter also counts when a rule needs it), `mount.listeners`,
  `server.listeners`. Compared with `== != > >= < <=`.
- **Actions:** `send "/mount"` (302 with `Location`, decisive) and `limit D` (non-decisive, shortest
  wins, caps the stream session; HLS unaffected). Neither is allowed in `source { }`.
- **Time:** `time.between(a, b)` (half-open, wraps midnight) and `day`, in a fixed `timezone ±HH:MM`
  (UTC by default). No tz database: it would be a large dependency, and the main audience is on UTC.
- Tests can set every new value; the clock defaults to Monday 12:00 local.
- Measured: ~0.5 µs per decision for 20 rules (release build).

## Tests and tools

- `test` blocks run at startup, `--check` and reload. A failure refuses startup or keeps the old rules.
- Tests use local lists, the configured GeoIP/ASN data (or `country:` / `asn:` overrides), and treat
  remote lists as empty so results never depend on the network.
- `quikcast --config F --explain --ip A [--ua S] [--mount M] [--country CC] [--asn N] [--source]`
  prints each rule, whether it matched, and the decision.

## Limits

| What | Limit |
|---|---|
| Rules file | 1 MiB |
| Rules (both scopes) | 1,000 |
| `let` bindings | 1,000 |
| Tests | 500 |
| Expression nesting | 32 |
| Expression nodes, whole file | 50,000 |
| Inline list items | 10,000 |
| Lists loaded | 64 (32 remote) |
| Entries per list | 1,000,000 |

## Observability

Metrics (fixed inventory, no user labels): `rules_listener_denied_total`, `rules_listener_banned_total`,
`rules_source_denied_total`, `rules_logged_total`, `rules_evaluations_total`,
`rules_evaluation_nanoseconds_total`, `rules_list_fetches_total`, `rules_list_fetch_failures_total`,
`rules_list_rejected_total`. Per-rule hits and per-list state: `GET /api/rules`. Hits reset on reload.

## Implementation

`src/rules/`: `lexer.rs`, `parser.rs` (AST), `compile.rs` (names, types, limits → `Program`),
`eval.rs`, `lists.rs` (`RangeSet`, file parsing, fetcher), `mod.rs` (public surface). The compiled
`Program` lives in the reload `Snapshot`; evaluation allocates nothing and takes `&Program` plus a
small request view whose country/ASN lookups are lazy and cached per request.
