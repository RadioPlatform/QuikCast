# Quikcast documentation

The source of <https://quikcastdocs.streamafrica.net/>. It is a [VitePress](https://vitepress.dev/) site with Markdown pages in `guide/`, `reference/` and `clients/`, plus `changelog.md`.

Writing rules, such as where each fact lives, are in [`internal/CONTRIBUTING.md`](internal/CONTRIBUTING.md). The `internal/` folder is not published.

## Work on it

You need Node.js. From this folder:

```sh
npm ci
npm run dev
```

`npm run dev` serves the site locally with live reload.

## Build

```sh
npm run build
```

This regenerates `public/ai.md`, then builds the site. It fails on dead page links. Section anchors (`#heading`) are not checked.

`public/ai.md` is generated from the pages by `scripts/build-ai-md.mjs`. Do not edit it by hand. Its introduction is `internal/ai-intro.md`. A new page must be added to `PARTS` in the script, or the build stops and says so. To confirm it is current without writing it, run `npm run ai:check`.

## Deploy

```sh
npm run deploy
```

This builds the site and publishes it with Wrangler, so it needs access to the Cloudflare account that hosts it. `npm run preview:worker` runs the same build locally under Wrangler.
