---
aside: false
---

# Config generator

Answer a few questions and get a ready-to-use `quikcast.toml`, the commands that create its secret files, and the command that checks it. Nothing you type leaves your browser.

The generator covers the common setup: listeners, mounts (with fallback, limits, signed links and per-mount restrictions), HTTPS, proxies, the management API, the operator console, global restrictions, dynamic mounts, relays and HLS ingest. For everything else, such as `[limits]`, `[primary]` and `[replica]`, start from the generated file and add the settings you need from the [configuration reference](/reference/configuration).

Secrets are always written as `secret_file` paths, never inline. After saving the file next to `secrets/`, run the secrets commands, then validate with `--check`.

<ClientOnly>
  <ConfigGenerator />
</ClientOnly>
