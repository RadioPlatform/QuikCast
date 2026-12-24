# Console, sign-in and status page

A React and TypeScript app that `src/ui.rs` embeds in the Quikcast binary.

`dist/` is built from `src/` and **checked in**, so building Quikcast never needs Node. After changing anything here, run the build and commit `dist/` with the source. CI runs the commands below and fails if `dist/` does not match.

```sh
npm ci
npm run lint          # types and lint rules
npm run format:check
npm test
npm run build         # writes dist/ and checks it
```

To see a change, run `npm run build`, then rebuild and restart Quikcast: the files are embedded when it compiles.

## Rules the server enforces

- The pages allow only this server's own scripts, styles and fonts. Inline scripts, inline `<style>` tags and files from other hosts are blocked, which rules out libraries that inject styles.
- `src/ui.rs` serves four fixed names: `app.js`, `style.css`, `geist.woff2` and `geist-mono.woff2`. A new file needs a new route.
- A proxy may serve the console under a prefix. Build addresses with `prefix` from `src/lib/api.ts`, and keep `="/console…"` and `="/"` in the HTML pages exactly so, since the server rewrites them.
- Counters can be larger than JavaScript numbers hold. Type them as `Count` and show them with `src/lib/format.ts`.

The look is described in `DESIGN.md` here. The docs site has its own, in the repository root.

Geist and Geist Mono are under the SIL Open Font License; see `src/fonts/OFL.txt`.
