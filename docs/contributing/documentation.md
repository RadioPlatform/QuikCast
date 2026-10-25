# Writing docs

These docs are built with [VitePress](https://vitepress.dev/) from the Markdown files in the `docs/` folder.

## Preview locally

```sh
cd docs
npm ci
npm run dev       # live preview at http://localhost:5173/QuikCast/
npm run build     # production build in docs/.vitepress/dist
```

The site is served under `/QuikCast/` for GitHub Pages. To preview at the root, set `DOCS_BASE=/`:

```sh
DOCS_BASE=/ npm run dev
```

## Layout

| Folder | Purpose |
|---|---|
| `docs/guide/` | Task-focused pages for operators, in the order a newcomer needs them. |
| `docs/reference/` | Complete, lookup-style pages: every setting, endpoint, metric. |
| `docs/contributing/` | For people changing Quikcast itself. |
| `docs/internal/` | Archived design notes and evidence. Not published. |

The sidebar lives in `docs/.vitepress/config.mts`. Add new pages there.

## Style

- **Start with what the reader wants to do**, then explain. A guide page should be usable top to bottom.
- **One home for every fact.** Link to the reference instead of repeating it in guides.
- **Show a complete, working example** before the details. Test every command you write.
- **Say why**, not just what: explain what a setting protects against.
- Use plain words. Define a term the first time, or link to the [glossary](/reference/glossary).
- Use placeholder hostnames (`example.com`, `203.0.113.0/24`) and never real addresses, passwords or captures.

### Callouts

```md
::: tip
Helpful but optional.
:::

::: warning
Something that can cause trouble.
:::

::: danger
Security or data-loss risk.
:::
```

### Reference entries

Settings in the configuration reference start with a "meta line" in a blockquote:

```md
### `ring_bytes`

> **Type** `integer` · **Default** `4194304` · **Applies** restart

Description in plain language.
```

### Diagrams

Use fenced `mermaid` blocks for flows and sequences.

## Keep it true

When you change behaviour, update the docs in the same pull request. Commands in the quickstart and examples in the reference are the first things users copy, so run them.
