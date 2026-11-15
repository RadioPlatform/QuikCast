# Writing the docs

This folder is not published (`srcExclude` in `.vitepress/config.mts`).

## One fact, one home

State each fact on one page only. Everywhere else, give a short pointer and a link. When a fact appears twice, the copies drift apart.

| Topic | Home | Other pages should |
|---|---|---|
| Supported audio formats and content types | `guide/mounts.md#supported-formats` | link to it |
| HLS formats and `codecs` combinations | `reference/hls-ingest-api.md#supported-combinations` | link to it |
| Relay protocols, formats and safety rules | `guide/relays.md` (What a relay can pull, Safety rules) | link to it |
| Upstream credentials and redirects for relays | `guide/relays.md#upstreams-that-need-a-password` | link to it |
| Encoder connection errors (401, 403, 404, 409, 415) | `guide/troubleshooting.md#my-encoder-cannot-connect` | link to it |
| Memory budget, listener and descriptor sizing | `reference/limits.md` | link to it |
| Live DJ over automation (use Liquidsoap) | `guide/introduction.md#how-it-fits-with-icecast-and-liquidsoap` | link to it |
| What reloads and what needs a restart | `reference/configuration.md#what-can-be-reloaded` | link to it |
| Remote management settings and caveats | `reference/configuration.md#remote-management` | link to it |
| Console path prefix (`X-Forwarded-Prefix`) rules | `reference/configuration.md#ui` | link to it |
| Restart resets runtime state | `guide/production.md` | mention in one line at most |

## Guide versus reference

- **Guide** pages explain how and why, with examples. They link to the reference for exact settings.
- **Reference** pages hold exact keys, defaults, ranges and API fields. They link to the guide for behaviour and examples.
- Symptom tables in `troubleshooting.md` may restate a cause in a few words, but must link to the page that explains it.

## Before you add a section

Search the docs for the topic first, for example `grep -rn "ICY 200" docs --include='*.md'`. If it already exists, extend that page.

After editing, run `npm run build` in `docs/`. It fails on dead page links. Section anchors (`#heading`) are not checked, so click through the ones you changed.

`public/ai.md` is generated from these pages by `scripts/build-ai-md.mjs`, and `npm run build` regenerates it. Its hand-written intro is `internal/ai-intro.md`: update it when a core fact changes. A new page must also be added to `PARTS` in the script, or the build stops and says so.
