---
name: Quikcast Console
description: The operator console, sign-in page and public status page, built from one ground, hairlines, one blue and compact tables.
colors:
  blue: "#2563eb"
  blue-hover: "#1d4ed8"
  blue-text: "#1d4ed8"
  on-blue: "#ffffff"
  page: "#fcfcfd"
  selected: "#ffffff"
  raised: "#ffffff"
  hover: "#f3f4f7"
  pressed: "#e9ebf0"
  line: "#e6e8ec"
  line-strong: "#d3d6dd"
  text: "#15171c"
  text-2: "#5a606c"
  live: "#15803d"
  warn: "#a14f06"
  warn-soft: "#fef6e7"
  bad: "#c02626"
  bad-hover: "#a31d1d"
  bad-soft: "#fdeeee"
  blue-dark: "#2f6bf0"
  blue-hover-dark: "#245ad8"
  blue-text-dark: "#7ba8ff"
  page-dark: "#0f1013"
  selected-dark: "#3a3f49"
  raised-dark: "#17191d"
  hover-dark: "#1c1f24"
  pressed-dark: "#212429"
  line-dark: "#22252b"
  line-strong-dark: "#353941"
  text-dark: "#eceef2"
  text-2-dark: "#9aa1ae"
  live-dark: "#4ac47a"
  warn-dark: "#eba844"
  warn-soft-dark: "#251c0d"
  bad-dark: "#d33a3a"
  bad-hover-dark: "#bb2f2f"
  bad-soft-dark: "#2b1416"
  bad-text: "#c02626"
  bad-text-dark: "#ff8d8d"
typography:
  display:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "26px"
    fontWeight: 600
    lineHeight: "32px"
    letterSpacing: "-0.025em"
    fontFeature: "tabular-nums"
  headline:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "20px"
    fontWeight: 600
    lineHeight: "28px"
    letterSpacing: "-0.015em"
  title:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 600
    lineHeight: "20px"
  body:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: "20px"
    fontFeature: "tabular-nums"
  label:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "12.5px"
    fontWeight: 500
    lineHeight: "20px"
  mono:
    fontFamily: "Geist Mono, ui-monospace, monospace"
    fontSize: "0.93em"
    fontWeight: 400
rounded:
  tag: "5px"
  sm: "6px"
  md: "7px"
  segments: "8px"
  notice: "9px"
  menu: "10px"
  dialog: "12px"
  full: "50%"
spacing:
  control-gap: "8px"
  cell-edge: "10px"
  cell-gap: "20px"
  section: "32px"
  gutter: "36px"
components:
  button:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.text}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "32px"
  button-hover:
    backgroundColor: "{colors.hover}"
  button-active:
    backgroundColor: "{colors.pressed}"
  button-primary:
    backgroundColor: "{colors.blue}"
    textColor: "{colors.on-blue}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "32px"
  button-primary-hover:
    backgroundColor: "{colors.blue-hover}"
  button-danger:
    backgroundColor: "{colors.bad}"
    textColor: "#ffffff"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "32px"
  button-danger-hover:
    backgroundColor: "{colors.bad-hover}"
  button-small:
    rounded: "{rounded.sm}"
    padding: "0 9px"
    height: "26px"
  icon-button:
    textColor: "{colors.text-2}"
    rounded: "{rounded.sm}"
    size: "28px"
  icon-button-hover:
    backgroundColor: "{colors.pressed}"
    textColor: "{colors.text}"
  nav-link:
    textColor: "{colors.text-2}"
    rounded: "{rounded.md}"
    padding: "0 10px"
    height: "32px"
  nav-link-current:
    backgroundColor: "{colors.pressed}"
    textColor: "{colors.text}"
  segments:
    backgroundColor: "{colors.hover}"
    textColor: "{colors.text-2}"
    rounded: "{rounded.segments}"
    padding: "2px"
  segment-selected:
    backgroundColor: "{colors.selected}"
    textColor: "{colors.text}"
    rounded: "{rounded.sm}"
    padding: "0 10px"
    height: "26px"
  input:
    backgroundColor: "{colors.page}"
    textColor: "{colors.text}"
    rounded: "{rounded.md}"
    padding: "0 11px"
    height: "36px"
  table-row:
    height: "45px"
  table-row-dense:
    height: "38px"
  notice:
    backgroundColor: "{colors.warn-soft}"
    textColor: "{colors.text}"
    rounded: "{rounded.notice}"
    padding: "10px 14px"
  notice-bad:
    backgroundColor: "{colors.bad-soft}"
---

# Design System: Quikcast Console

This covers the pages served by the Quikcast binary: the console, sign-in and the public status page. The documentation site has a separate system in the repository root. Tokens live in `src/style.css`, and that file wins if it and this one disagree.

## Overview

**Creative North Star: "Familiar, Much Sharper"**

A standard sidebar-and-table console, done carefully. The operator is often doing something else, so a page answers in order: is anything wrong, who is listening, which stream. The sidebar and the page share one ground. Hairlines and spacing do the grouping that cards would do elsewhere.

Colour is kept for meaning. One blue marks what can be done and draws the listener line. Green, amber and red report state or danger, and always come with a word. When nothing is wrong, the attention list is not rendered at all.

**Key Characteristics:**
- One ground, 1px hairlines, no cards.
- Geist at 14px on a 20px line, with tabular numerals.
- State is a small shape plus a word.
- Compact rows: 45px, or 38px in one-line tables.
- Light and dark are equal, and follow the system until someone chooses.

### Adding a page

1. Add the name to `PAGES` in `src/lib/router.ts`, an entry to `NAV` in `src/components/Shell.tsx`, and a case in `src/pages/Console.tsx`. Pages live after `#`; build links with `href()`.
2. Start with `PageHead`. It sets the document title and moves focus to the heading after navigation.
3. Load with `useLive`. Show `LoadError` if the first load failed, `Loading` while waiting, `Empty` when there is nothing, then the content. Later failures keep the old data on screen, and the shell says how old it is when the server stops answering.
4. Use `Table` for things people compare, `Properties` for facts about one thing, and `Details` with `Raw` for every remaining field.
5. Ask before acting: pass anything that interrupts a stream, a listener or the server to `confirm()` from `useActions()`.
6. Check it in light and dark, at 390px, 760px, 1080px and 1440px wide, by keyboard, and with reduced motion. Then run the commands in `README.md` and commit `dist/` too.

### Server limits

The content security policy allows only this server's own scripts, styles, fonts, images and requests. On the HTML pages, audio may also come from other http or https hosts.

- No inline `<script>` or `<style>` tags, no `style="…"` in HTML, no CDN files, no libraries that inject style tags. React's `style` prop works, because it sets properties from script; use it only for computed values such as the chart cursor and volume level.
- Only `app.js`, `style.css`, `geist.woff2` and `geist-mono.woff2` are served. Any other file needs a route in `src/ui.rs`.
- `data:` images are blocked. Draw icons as inline SVG, normally from `lucide-react`.

## Colors

Cool near-white and near-black neutrals with one saturated blue; every other hue reports something. The names below are the custom properties in `src/style.css`. Dark values carry a `-dark` suffix in the frontmatter only.

### Primary
- **Brand Blue** (`--blue`): fills for primary buttons and round play buttons, the chart line and its 9% area, the volume level, the dot in the wordmark. White text sits on it (`--on-blue`).
- **Brand Blue, hover** (`--blue-hover`): the hover fill of those buttons.
- **Link Blue** (`--blue-text`): blue as text or icon: links, the current page's icon, the check in a pick list, the playing button, the focus ring. It is lighter than the fill in dark mode so it stays readable.

### Neutral
- **Ground** (`--page`): page, sidebar, player bar and input backgrounds.
- **Raised** (`--raised`): plain buttons, menus and dialogs.
- **Hover** (`--hover`): row and plain-button hover, and the track behind segments.
- **Pressed** (`--pressed`): current page, icon-button hover, active menu option, tags, loading bars, the theme switch track.
- **Selected** (`--selected`): only the chosen segment. It has its own token because in dark mode it must be lighter than its track, where `--raised` would vanish.
- **Hairline** (`--line`): rules between rows and regions, chart gridlines, and the edges of dialogs and menus.
- **Strong Hairline** (`--line-strong`): edges of buttons and inputs, the chart cursor, the baseline of a row's trace.
- **Ink** (`--text`) and **Quiet Ink** (`--text-2`): main text, and labels, headers, secondary lines and off-air rows.

### Status
- **On-Air Green** (`--live`): the filled dot and the copied tick. The word beside the dot stays in the text colour.
- **Attention Amber** (`--warn`, on `--warn-soft`): retrying, connecting, waiting, draining, and the attention list.
- **Stop Red** (`--bad`, `--bad-hover`, on `--bad-soft`): the confirming button and error messages. Red text is always `--bad-text`: it equals `--bad` in light and is lighter in dark, where the fill colour is too dark to read.

### Named Rules

**The One Blue Rule.** Blue means "you can act here", "this is chosen" or "this is the listener line". A chosen nav item or segment is a neutral fill; blue goes on the nav icon, not behind the label.

**The Red Waits Rule.** A destructive button looks ordinary at rest, turns red on hover, and is solid red only in its confirmation. The other use of red is an error message: the server is not answering, an action failed, sign-in was refused, or audio could not play. A failing relay is amber, because it is still retrying.

**The Two Blocks Rule.** Dark values appear twice in `src/style.css`: under `[data-theme="dark"]` and under the system preference. Change both together.

**The Contrast Rule.** Text needs at least 4.5:1 on every ground it can land on, hover and selected fills included.

## Typography

**Body Font:** Geist (with system-ui, sans-serif)
**Label/Mono Font:** Geist Mono (with ui-monospace, monospace)

**Character:** One family at a few close sizes; weight and ink set the order. Both fonts are variable files served by Quikcast.

### Hierarchy
- **Display** (600, 26px, 32px): the listener count at the head of the chart, and nothing else.
- **Headline** (600, 20px, 28px): the page title. A parent link beside it has the same size at regular weight in quiet ink. The public page title is 24px.
- **Title** (600, 14px, 20px): section headings. 16px in dialogs, 15px for empty states and public stream names, 13px for groups inside raw data.
- **Body** (400, 14px, 20px): everything else. Buttons, nav items and row names are 500. Long explanations stop at 68ch, empty states at 48ch.
- **Small** (13px): segments, small buttons, notes and player status.
- **Label** (500, 12.5px): table headers, in sentence case. The second line of a cell is 12.5px regular on a 16px line; chart axes and nav counts are 12px.
- **Mono** (0.93em): inline code. Tags use 12px on an 18px line.

### Named Rules

**The Longhand Rule.** Set `font-family`, `font-size` and `line-height` separately. The `font` shorthand resets `font-variant-numeric`, so live numbers start to jitter. `font: inherit` on controls is safe; the two fixed shorthands in the stylesheet set mono text, whose digits are already equal width.

**The Mono Rule.** Mono is for what someone copies or matches exactly: URLs, IP addresses, IDs, configuration names, and values shown as tags. Mount paths are names here, so they are set in Geist, as are numbers, times and player names.

## Layout

The console is a two-column grid: a 232px sticky sidebar and a fluid main column, up to 1320px wide and centred, with 22px above, 36px at the sides and 64px below. Overview and a mount page add a 296px facts column on the right, 36px away. Sections sit 32px apart; the page head has 20px under it. The public page is one 800px column and sign-in one 320px column.

The player bar (64px) appears once something plays and sticks to the bottom of the main column.

**Tables.** Rows are 45px, enough for a name with a second line. Use `dense` (38px) only when every row is one line. Cells have 20px between them and 10px at the table's edges. One column may be `wide`: it takes the spare width and shortens with an ellipsis. Numbers align right.

**Page widths**
- **1080px and below:** the facts column drops under the main content.
- **760px and below:** the sidebar becomes a header with a scrolling row of links; nav icons, counts and the "Sign out" label go, but the relay warning stays. Side padding is 16px. The search takes a full row, the volume slider goes, and public stream links move under the name.

**Table widths** are container queries on the table's own space, not the window's:
- **900px and below:** columns with priority `low` go.
- **560px and below:** columns with priority `mid` go too, and the cell gap is 12px.

Never give a priority to the name, the state or the row's actions.

**Touch** (`pointer: coarse`): icon buttons, buttons, the search field and the pick list grow to 40px; small buttons, segments, theme buttons, menu links and Sign out to 36px. The `/` key hint is hidden. Give any new control under 36px the same treatment.

### Named Rules

**The One Line Box Rule.** Everything directly inside a cell must start from a block-level box, so all text in a row shares one line. State, row links and buttons are set to `display: flex` inside cells for this reason; inline-flex sits on the baseline and drifts by a pixel or two. Do the same for a new kind of cell content.

## Elevation & Depth

Flat. The sidebar, player bar and tables are separated from the page by a hairline, never by a shadow or another ground.

### Shadow Vocabulary
- **Overlay** (`box-shadow: var(--shadow)`): dialogs, the side sheet and the pick list, which really do float. Dialogs also dim the page with `--veil`.
- **Selected segment** (`box-shadow: 0 1px 2px rgb(16 20 32 / 0.12)`): lifts the chosen segment out of its track.

### Named Rules

**The Hairline Rule.** Group with a heading, space and 1px rules. If a section seems to need a card, give it a heading and a top line instead.

## Shapes

Gently rounded controls, square data. Buttons, inputs and nav items are 7px; small buttons, icon buttons and items inside a track or menu are 6px; tracks 8px, notices 9px, menus 10px, dialogs 12px. The side sheet is square because it meets the window's edge. Tables and lists have no outer border or radius.

Circles are for the play buttons in the player bar and on the public page, slider thumbs and state dots. Icons are 16px outlines with a 1.75px stroke; play and stop are filled.

## Components

### Buttons
- **Plain** (32px): raised fill with a strong hairline. The default for page actions.
- **Primary** (blue): the main action of a page or form, such as Play or Sign in. At most one per view. Both of those are 36px high.
- **Quiet danger:** a plain button whose edge and label turn red on hover. Use it for anything that then asks for confirmation.
- **Danger** (red): only inside the confirmation.
- **Small** (26px): row actions. In a table it is bare quiet text until its row is hovered or it takes focus, so a column of them is not a wall of boxes.
- **Icon button** (28px): copy, play, dismiss. It always has an `aria-label` that names its target, for example "Play /live.mp3".
- **Focus:** a 2px link-blue outline, 2px out, on everything by default.

### Segments and theme switch
A 2px-padded track with the choice filled in `--selected`. Use it for two to four short options that apply at once, with `aria-pressed` on each button. A count may follow the label. For longer lists use `Select`, which handles the keyboard and shows a check on the current option.

### State
| Tone | Mark | Used for |
| --- | --- | --- |
| `live` | filled green circle | On air, Connected, Accepting connections |
| `warn` | amber diamond, amber word | Retrying, Connecting, Waiting |
| `off` | hollow quiet circle, quiet word | Off air, Disabled, Waiting for listeners |

Use the `State` component and always pass a word. The wording for mounts and relays lives in `src/lib/format.ts`.

### Tables
Quiet header, hairline under every row, hover fill across the row. The name is a row link, and the whole row opens it; buttons stay clickable above that. Rows for things that are off are muted. Sortable headers show an arrow only when active, and number columns start with the largest. An empty value is a quiet en dash (`DASH`). Shortened text keeps its full value in a tooltip.

### Properties
Quiet name on the left, value on the right, hairlines between. This is what replaces a row of stat cards. Round large values for reading and put the exact figure in the tooltip.

### Listener chart and trace
A 1.75px blue line over a 9% area, on three hairlines that match the three axis labels. The count is part of the chart's head and shows the pointed-at moment while hovering. A trace is the same drawing at 112 by 24px, one per row. Each has a text description of its peak. While there is less history than the window, the axis starts at the first record, so the line still fills the width.

### Notices and attention
A tinted strip with a warning icon and a plain sentence: bold for what happened, then what happens next. Amber for problems that are being retried, red for failures. Overview lists up to four problems, each linking to the thing at fault when there is one, then counts the rest.

### Inputs
36px high in forms, 32px in toolbars, on the page ground with a strong hairline. Focus turns the edge blue with a soft 2px ring. Form errors appear as red text above the button and are announced.

### Dialogs
The browser's own `<dialog>`. A confirmation is 440px wide: a question as its title, one or two sentences on what will happen to listeners, Cancel focused first, and a verb on the red button. A sheet is 420px, slides in from the right, and shows one row's details.

### Navigation
32px links with an icon, a label and a quiet count. Hover has the lighter hover fill, so only the current page has the pressed fill. The current page has a pressed fill and a blue, filled icon. Every icon has a filled twin in `src/components/navIcons.tsx`; draw one for any new page. At the foot, the theme switch and Sign out are full-width rows on the same edges and icon column as the menu; on phones they sit side by side in the header. A relay that is retrying puts an amber triangle beside "Relays". A skip link comes first in the page.

### Motion
Short, and only where it explains something. Hover fills fade in 120ms, disclosure arrows turn in 160ms, the sheet slides in 260ms, and the chart draws once in 900ms; the last three use `--ease`. Loading bars breathe every 1.6s. With reduced motion, animations end at once and transitions are off, so nothing may depend on seeing movement.

## Do's and Don'ts

### Do:
- **Do** use the tokens. A new colour needs a light value and both dark values.
- **Do** write a state as a mark and a word.
- **Do** say what an action does to listeners before doing it.
- **Do** keep the server's exact figures reachable: `count()` and `bytes()` for reading, the raw value in a tooltip.
- **Do** build paths with `prefix` from `src/lib/api.ts`, since a proxy may serve the console under a prefix.
- **Do** test live-updating numbers for jitter.

### Don't:
- **Don't** put sections or totals in cards. Use a heading, hairlines and `Properties`.
- **Don't** give the sidebar its own ground.
- **Don't** show a red button at rest outside a confirmation.
- **Don't** use blue as decoration or for a second data series without a decision to extend the palette.
- **Don't** use the `font` shorthand for Geist text.
- **Don't** set mount paths, numbers or whole tables in mono.
- **Don't** load anything from another host, or add inline script or style tags.
