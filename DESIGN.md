---
name: Quikcast Docs
description: A technical manual set like a spec sheet, with hairline rules, tight type and exact values that are easy to scan and copy.
colors:
  brand: "#2563eb"
  brand-text: "#1d4ed8"
  brand-text-dark: "#7ba8ff"
  brand-hover: "#1d4ed8"
  brand-hover-dark: "#3b73f0"
  on-brand: "#ffffff"
  bg: "#ffffff"
  bg-soft: "#f6f7f9"
  bg-sunken: "#eceff3"
  line: "#e4e7ec"
  line-strong: "#cfd4dd"
  text: "#12151c"
  text-2: "#444b5a"
  text-3: "#5f6776"
  bg-dark: "#0a0c11"
  bg-soft-dark: "#10131a"
  bg-sunken-dark: "#161a23"
  bg-elev-dark: "#131720"
  line-dark: "#20252f"
  line-strong-dark: "#323a49"
  text-dark: "#e7e9ee"
  text-2-dark: "#a8aebc"
  text-3-dark: "#8b93a3"
  tip-bg: "#edf8f2"
  tip-line: "#b9e1c9"
  tip-text: "#146236"
  info-bg: "#eef3ff"
  info-line: "#c4d5fa"
  info-text: "#1d3f9c"
  warn-bg: "#fff6e6"
  warn-line: "#efd79d"
  warn-text: "#874900"
  danger-bg: "#fdefef"
  danger-line: "#f2c2c2"
  danger-text: "#a01c1c"
typography:
  display:
    fontFamily: "Geist Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "clamp(2.25rem, 1.4rem + 2.6vw, 3.25rem)"
    fontWeight: 650
    lineHeight: 1.06
    letterSpacing: "-0.035em"
  headline:
    fontFamily: "Geist Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.5rem"
    fontWeight: 600
    lineHeight: 1.3
    letterSpacing: "-0.012em"
  title:
    fontFamily: "Geist Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.1875rem"
    fontWeight: 600
    lineHeight: 1.4
    letterSpacing: "-0.012em"
  body:
    fontFamily: "Geist Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1rem"
    fontWeight: 400
    lineHeight: 1.7
  label:
    fontFamily: "Geist Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "0.8125rem"
    fontWeight: 650
    lineHeight: 1.5
  code:
    fontFamily: "Geist Mono Variable, ui-monospace, SF Mono, Menlo, Consolas, monospace"
    fontSize: "0.8125rem"
    fontWeight: 400
    lineHeight: 1.7
rounded:
  xs: "4px"
  code-inline: "5px"
  sm: "6px"
  md: "8px"
spacing:
  xs: "4px"
  sm: "10px"
  md: "16px"
  lg: "28px"
  xl: "56px"
components:
  button-primary:
    backgroundColor: "{colors.brand}"
    textColor: "{colors.on-brand}"
    rounded: "{rounded.sm}"
    padding: "0 16px"
    height: "40px"
  button-primary-hover:
    backgroundColor: "{colors.brand-hover}"
  button-plain:
    backgroundColor: "{colors.bg}"
    textColor: "{colors.text}"
    rounded: "{rounded.sm}"
    padding: "0 16px"
    height: "40px"
  button-text:
    textColor: "{colors.brand-text}"
    rounded: "{rounded.sm}"
    padding: "0 6px"
    height: "40px"
  spec-strip:
    backgroundColor: "{colors.bg-soft}"
    textColor: "{colors.text-2}"
    rounded: "{rounded.sm}"
    padding: "7px 14px"
  code-block:
    backgroundColor: "{colors.bg-soft}"
    textColor: "{colors.text}"
    rounded: "{rounded.md}"
    padding: "14px 18px"
  callout:
    backgroundColor: "{colors.info-bg}"
    textColor: "{colors.info-text}"
    rounded: "{rounded.md}"
    padding: "14px 16px 14px 44px"
  nav-link-active:
    backgroundColor: "{colors.bg-sunken}"
    textColor: "{colors.text}"
    rounded: "{rounded.sm}"
    padding: "6px 12px"
  sidebar-link-active:
    textColor: "{colors.brand-text}"
    rounded: "{rounded.sm}"
    padding: "5px 10px"
  search-trigger:
    backgroundColor: "{colors.bg-soft}"
    textColor: "{colors.text-3}"
    rounded: "{rounded.sm}"
    height: "34px"
---

# Design System: Quikcast Docs

## Overview

**Creative North Star: "The Spec Sheet"**

The documentation reads as a technical manual set like a spec sheet. Cool, blue-tinted neutrals (white by day, near-black by night) carry hairline rules and tight type, and a single blue accent marks the one thing to act on or the place you are. Geist is used for reading and UI; Geist Mono appears only where a value is meant to be read exactly or copied. Settings in the reference are keyed entries, not prose.

Density is calm and compact: a 56px top bar, a left rail, a 720px reading column and a right "On this page" outline. Structure comes from 1px lines and spacing, never from cards, shadows or decoration. The home page is a headline, three actions, a short fact strip and the real quickstart code, followed by a hairline-ruled index of topics as rows.

**Key Characteristics:**
- One accent (brand blue) on cool neutrals; light and dark are both first-class.
- 1px hairline rules define structure; radii are 6px (controls) and 8px (containers).
- Mono is reserved for code, keys and spec values; tables use tabular numerals.
- Flat at rest. The only shadow is one soft popover shadow, used on the mobile drawer and the search dialog.
- Recognizable with all words removed: the hairline grid and the mono spec strips.

## Colors

Cool blue-tinted greys with one saturated blue; status tints appear only inside callouts and validation messages.

### Primary
- **Brand Blue** (#2563eb): fills the primary button, the focus ring, the active tab underline, the active outline marker, selection tint and hover borders. It is a fill and a line colour, not a text colour on white.
- **Link Blue** (#1d4ed8 light, #7ba8ff dark): the text-safe accent for links, active sidebar item, "Read" affordances and the label of a pager. Hover fill for the primary button is #1d4ed8 light and #3b73f0 dark. Soft active wash is the brand at 9% (light) or the dark link blue at 13%.

### Neutral
- **Paper** (#ffffff light, #0a0c11 dark): page ground.
- **Soft Panel** (#f6f7f9 light, #10131a dark): code blocks, spec strips, table headers, search trigger, hover wash.
- **Sunken** (#eceff3 light, #161a23 dark): inline code chip, active top-nav link.
- **Elevated** (#ffffff light, #131720 dark): copy button, popovers, search dialog.
- **Hairline** (#e4e7ec light, #20252f dark): every default border and divider.
- **Hairline Strong** (#cfd4dd light, #323a49 dark): input and control borders, kbd, scrollbar thumb.
- **Ink** (#12151c light, #e7e9ee dark): headings and primary text.
- **Ink 2** (#444b5a light, #a8aebc dark): body in secondary roles, taglines, descriptions.
- **Ink 3** (#5f6776 light, #8b93a3 dark): metadata, labels, line markers.

### Status tints (callouts)
- **Tip** green, **Info** blue, **Warning** amber, **Danger** red. Each is a trio of background, 1px line and text colour, with dark-mode counterparts (see the sidecar for values); the text colour also tints the callout icon and title.

### Named Rules
**The One Voice Rule.** Brand blue is the only chromatic accent outside status tints. Everything else is neutral.

**The Text-Safe Rule.** Blue used as text uses Link Blue, never the Brand Blue fill, so contrast holds in both modes.

## Typography

**Reading and UI Font:** Geist Variable (with ui-sans-serif, system-ui, sans-serif)
**Code and Values Font:** Geist Mono Variable (with ui-monospace, SF Mono, Menlo, Consolas, monospace)

**Character:** A neutral grotesque with tight tracking on large sizes, paired with its own mono so code and prose share proportions. Body sets with `cv11` and `ss01` stylistic features on.

### Hierarchy
- **Display** (650, clamp 2.25rem to 3.25rem, 1.06, -0.035em): the home headline only.
- **Page title / h1** (650, clamp 2rem to 2.5rem, 1.15, -0.025em): doc page title.
- **Headline / h2** (600, 1.5rem, 1.3): section heading, with a hairline above and 28px padding.
- **Title / h3** (600, 1.1875rem, 1.4): subsections. When an h3 begins with inline code it becomes a keyed entry (1.0625rem, hairline above, mono key at 550).
- **Body** (400, 1rem, 1.7): reading text in a 720px column.
- **Label** (650, 0.8125rem): sidebar group titles, outline title, callout titles; the same size at 500 for spec strips and table headers.
- **Code** (400, 0.8125rem, 1.7): code blocks; inline code is 0.86em.

### Named Rules
**The Mono-For-Values Rule.** Geist Mono marks keys, defaults, commands and code, nothing else. Prose, headings and buttons stay in Geist.

**The Tabular Rule.** Tables set `tabular-nums` so values align.

## Layout

A 1400px frame with a 264px sidebar rail, a main column and, on docs pages, a 224px outline. The reading column is 720px; a `wide` page may take 1040px. The home uses a 1200px container, two columns (1.15fr and 1fr, 56px gap), then a two-column topic index (48px column gap).

Spacing is a loose 4/8/14/28/56 rhythm: paragraphs have 14px margins, h2 has 56px above, 28px padding below its rule, h3 36px, keyed entries 44px with 22px padding. Doc padding is 48px 40px on desktop.

Responsive: at 1199px and below the outline disappears; at 959px and below the sidebar becomes a left drawer (min(320px, 86vw)) with a scrim, the top-bar links move into it, search collapses to an icon, the home stacks to one column and actions stretch. Tables become horizontally scrollable at 720px. Touch devices (`hover: none`) show copy buttons permanently in a 38px strip above the code. Print hides the shell and prints content on white.

## Elevation & Depth

Flat. Depth is conveyed by tonal panels (Soft Panel, Sunken) and 1px hairlines. The single exception is a popover shadow, used for the mobile drawer and the search dialog only.

### Shadow Vocabulary
- **Popover** (`box-shadow: 0 12px 32px -8px rgba(18,21,28,0.18), 0 2px 6px rgba(18,21,28,0.06)`; dark: `0 16px 40px -8px rgba(0,0,0,0.6), 0 2px 8px rgba(0,0,0,0.4)`): transient layers over content.

### Named Rules
**The Flat-At-Rest Rule.** Content surfaces carry no shadow. A shadow means the layer floats above the page.

## Shapes

Two radii do almost all the work: 6px for controls, links and strips, 8px for containers such as code blocks, callouts, tables, images and pager cards. Inline code is 5px, kbd 4px. Borders are always 1px; the active tab and active outline item use a 2px or 1px accent line. Tables are a bordered rounded box with vertical hairlines between cells. Images carry a hairline border and the container radius.

## Components

### Buttons
- **Shape:** 6px radius, 40px tall, 16px horizontal padding, 15px text at weight 550.
- **Primary:** Brand Blue fill, white text; hover darkens to the hover blue.
- **Plain:** hairline-strong border on Paper; hover tightens the border to Ink 3 and fills Soft Panel.
- **Text:** Link Blue, 6px padding, underlines on hover.
- The home maps the first action to primary, the second to plain and the rest to text.

### Spec strip
The configuration meta blockquote (one that begins with a bold label) becomes a Soft Panel strip with a hairline border, 6px radius and 0.8125rem text. Labels are Ink 3 at 500; values are mono, Ink. The home fact list uses the same treatment as a definition list with a 4.5rem label column.

### Keyed entry
An h3 that starts with inline code carries a hairline above, extra top margin, and the key in code at 550 weight with no chip background. This, plus the spec strip, is the signature of the reference.

### Code blocks and groups
Soft Panel, hairline border, 8px radius, mono 0.8125rem. A language label sits top right (Ink 3, 0.6875rem) and swaps for a 30px copy button on hover or focus. Code groups share the container; tabs are 0.8125rem, with a 2px Brand Blue underline on the checked tab. Syntax colours come from Shiki dual themes.

### Callouts
A tinted box, 1px tone-coloured border, 8px radius, 44px left padding for a 17px stroked SVG icon (info, tip, warning, danger) masked in the tone colour. Titles are 0.8125rem at 650 in the tone colour. Collapsible `details` variants drop the icon.

### Navigation
- **Top bar:** 56px, sticky, Paper with a bottom hairline; logo (22px, separate light and dark files), links at 0.875rem weight 500 in Ink 2, active link on the Sunken wash, a search trigger with a mono shortcut chip and a theme toggle (34px icon buttons). External links get an arrow suffix.
- **Sidebar:** group titles at 650 in Ink; links 0.875rem Ink 2; the active link is Link Blue on the soft brand wash at 550. Scrolls the current page to the middle of the rail.
- **Outline:** a hairline rule at left; the active heading gets Link Blue and a 1px Brand Blue left border; sub-headings indent to 26px.
- **Pager:** two bordered 8px cards (Previous, Next); hover borders turn Brand Blue; the label is Link Blue.
- **Mobile:** the drawer slides in over a scrim in 0.28s, closes on Escape.

### Home topic index
Hairline-ruled rows in two columns, each with a 600 title, a secondary description and a Link Blue "Read" with a small arrow that nudges 3px on hover. No cards.

### Config generator
A restyled interactive tool: Soft Panel groups with hairline borders, 13px labels, 6px inputs, pill chips, and a wrapped, tokenised TOML output block with a copy action. Validation uses the callout status tints.

### Diagrams
Mermaid uses the plugin's neutral theme in light and its dark theme in dark mode, with only the font family (Geist) and a 15px size overridden, inside a Soft Panel container with hairline and 8px radius. There is no custom diagram palette.

## Do's and Don'ts

### Do:
- **Do** separate sections with 1px hairlines (Hairline) and spacing, not cards or fills.
- **Do** use Link Blue for any blue text and Brand Blue for fills, lines and focus rings.
- **Do** put keys, defaults, commands and values in Geist Mono and everything else in Geist.
- **Do** use 6px radius for controls and strips and 8px for containers.
- **Do** keep a 2px Brand Blue focus outline with 2px offset on every interactive element.
- **Do** write setting entries as an h3 starting with its key in code, followed by a spec strip and a description.
- **Do** keep light and dark as equal peers, taking colours only from the token set.

### Don't:
- **Don't** add shadows to content surfaces; the popover shadow is for floating layers only.
- **Don't** introduce a second accent colour or use status tints for decoration.
- **Don't** use mono for prose or headings.
- **Don't** build icon-card grids for navigation; use hairline-ruled rows.
- **Don't** hard-code colours or radii in components; read the tokens (the config generator's token colours and 10px radius are drift, see below).
- **Don't** let animations outlast 0.28s or ignore `prefers-reduced-motion`.

### Not canonized (defects carried by the build)
- The external-link arrow in the top bar and the mac shortcut glyph are text glyphs standing in for icons.
- The config generator hard-codes syntax token colours, 10px card radius and px type sizes outside the token system.

## Brand layer: landing page and chrome

The landing page and the site chrome follow the StreamAfrica look; reading pages keep the spec-sheet system above.

- **Palette:** Quikcast blue `#2563eb`, sun `#ffc21a`, ink `#0d1b3d`, cream `#fff4d6`. Sun is a fill carrying ink text (the landing canvas, the active sidebar item), never text on white.
- **Landing page:** a sun canvas in light mode and navy in dark. A large blue hero card, cream cards with 40px corners, an ink band (sun in dark mode) for the API, pill buttons and a blue closing card.
- **Chrome:** 64px nav with pill links, search and theme switch. The active link is ink (sun in dark mode), the active sidebar item is a sun-soft pill. Radii are 10–12px in content, 20–40px on the landing page, and pills for controls.
- **Dark mode:** navy `#0b1226` surfaces instead of near-black, text `#eef1f8`.
- Tokens live in `docs/.vitepress/theme/styles/tokens.css`. The landing page is `components/Home.vue`.
