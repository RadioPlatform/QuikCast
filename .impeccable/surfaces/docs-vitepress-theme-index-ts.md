---
version: 1
slug: "docs-vitepress-theme-index-ts"
primary_target: "docs/.vitepress/theme/index.ts"
related_targets: []
---

# Surface brief: Quikcast docs theme

Mode: Read (documentation: guides, a keyed configuration reference, a changelog). Scope: the whole VitePress site, replacing the default theme with a custom one. Code-led.

Reader: station operators and hosting/DevOps readers, equally. They complete a task, then return to look up exact keys. Constraints: local search, light and dark, mermaid diagrams, callouts, one code group, six screenshots, an interactive config generator page, logo files and brand blue (#2563eb) preserved. No emoji icons, no invented proof.

## Direction contract

THESIS: A technical manual set like a spec sheet: hairline rules, tight type, exact values easy to scan and copy. Refuses the default VitePress shell and the icon-card home page; the reference is read as keyed entries, not prose.

OWN-WORLD: Cool blue-tinted neutrals (white and near-black grounds), one accent (#2563eb, text-safe #1d4ed8 / #7aa7ff). Geist for reading and UI, Geist Mono for code and values only. 1px hairlines, 6-8px radii, no shadows beyond one soft popover shadow, tabular numerals in tables. Callouts are tinted boxes with an icon and 1px border. Recognizable with all words removed: hairline grid, mono spec strips.

STORY: The reader knows within one viewport where they are, what the docs cover, and the next step (a working station in 60 seconds). In the reference, each setting is an entry with a key, a spec strip (Type, Default, Applies) and a description.

FIRST VIEWPORT: Home: 56px top bar (logo, Guide, Reference, Changelog, search with shortcut, ai.md, theme toggle). Two columns on desktop: left, the headline, tagline and three actions (primary: Get started); right, the real 60-second quickstart code. Below, a hairline-separated index of the six topics as rows, no cards. Docs: left rail sidebar, 720px reading column, right "On this page" outline.

FORM: Spec-sheet manual, position 1 of 1 (direction pinned by the user: "clean and technical"; no roll). seed: none (unavailable)

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance

Signature moves: (1) the configuration "meta line" blockquote becomes a mono spec strip; (2) setting headings (h3 with code) become keyed entries with a hairline above and mono weight. Everything else is calm.
