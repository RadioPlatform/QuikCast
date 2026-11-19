# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users
Two equal audiences read the Quikcast documentation. Station operators run an internet radio station or live broadcasts: they install the server, connect an encoder and keep it running. Hosting providers and DevOps engineers deploy it for many stations through Docker, Dokploy and the management API. Both come to complete a task (set up, configure, secure, monitor, troubleshoot) and often return to look up an exact setting.

## Product Purpose
Quikcast is a small, fast audio streaming server written in Rust for internet radio and live broadcasts: one binary, one config file, every major audio format, HLS for browsers and apps, a built-in operator console. The documentation exists so a reader can get a working station in minutes and then find exact keys, defaults, limits and API fields without guessing.

## Positioning
A single binary and one TOML file that serves Icecast-style streams, HLS, relays, primary/replica fan-out and signed expiring links, with a console inside the binary and an admin API that stays on localhost by default.

## Operating Context
Readers move between a guide (how and why) and a reference (exact keys). They paste TOML, shell commands and encoder settings into terminals and config files, so code blocks and copy actions are central. The site is served as static files from Cloudflare Workers; `public/ai.md` is generated from the pages for AI agents.

## Capabilities and Constraints
- Built with VitePress; the site is Markdown plus Vue components. Pages use callouts (tip, info, warning, danger), one code group, Mermaid diagrams, screenshots, tables and a per-key reference format.
- Local search is required. Light and dark themes are required.
- An interactive config generator page (`reference/config-generator`) is part of the reference.
- Content is authoritative: facts live on one page only (see `docs/internal/CONTRIBUTING.md`).

## Brand Commitments
- The name is written "Quikcast" in prose and the logo files in `docs/public` (logo.svg, logo-light.svg, logo-dark.svg) stay as they are.
- The brand blue (#2563eb) remains the accent colour.
- Footer attribution: "A QuikCast, RadioPlatform project by Streamafrica."

## Evidence on Hand
Six real console screenshots in `docs/public/images`. No customer quotes, benchmarks or testimonials exist; none may be invented.

## Product Principles
- Answer the reader's task first; reference and guide stay clearly separate.
- Exact values are easy to find, scan and copy.
- Say what a setting does and what happens if it is wrong.
- Nothing decorative that slows a reader down.
