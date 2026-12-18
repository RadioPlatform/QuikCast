<script setup lang="ts">
import { computed, ref } from 'vue'
import { Content, useData, withBase } from 'vitepress'
import HeroSignal from './HeroSignal.vue'

type Action = { theme?: 'brand' | 'alt'; text: string; link: string }
type Topic = { title: string; details: string; link: string }

const { frontmatter } = useData()
const hero = computed(() => frontmatter.value.hero as { actions?: Action[] })
const topics = computed(() => (frontmatter.value.features ?? []) as Topic[])

const command = 'quikcast --config quikcast.toml'
const copied = ref(false)
let timer: ReturnType<typeof setTimeout> | undefined
async function copy() {
  try {
    await navigator.clipboard.writeText(command)
    copied.value = true
    clearTimeout(timer)
    timer = setTimeout(() => (copied.value = false), 1800)
  } catch {
    /* Clipboard blocked: the command stays selectable. */
  }
}

const api = [
  { name: 'Management API', text: 'Mounts, sources, listeners and bans over REST.', link: '/reference/management-api' },
  { name: 'Live events', text: 'Joins, leaves and source changes as a stream.', link: '/reference/management-api#listener-events' },
  { name: 'Metrics', text: 'Prometheus metrics and health checks.', link: '/reference/metrics' },
  { name: 'Icecast admin API', text: 'Existing panels read stats without changes.', link: '/guide/icecast-api' },
]

const rows = [
  {
    title: 'See who is listening',
    body: 'Live status and a listener list, built into the binary.',
    link: '/guide/operator-console',
    cta: 'Operator console',
    image: 'console-listeners.png',
    alt: 'The Quikcast console Listeners page: a table of connected listeners with address, player, time connected, data sent and Disconnect buttons.',
    w: 2880,
    h: 1120,
  },
  {
    title: 'Stay on air',
    body: 'A backup stream takes over when a source drops.',
    link: '/guide/fallback',
    cta: 'Backup streams',
    image: 'console-relays.png',
    alt: 'The Quikcast console Relays page listing configured relays and their connection state.',
    w: 2880,
    h: 1120,
  },
]
</script>

<template>
  <div class="home">
    <section class="hero">
      <div class="hero-top">
        <span class="tile"><img :src="withBase('/quikcast-mark.svg')" alt="" width="72" height="72" /></span>
        <span class="tag">Streaming server</span>
      </div>
      <div class="hero-body">
        <h1>The modern live audio streaming server.</h1>
        <div class="actions">
          <a
            v-for="(a, i) in hero.actions ?? []"
            :key="a.link"
            :href="withBase(a.link)"
            class="btn"
            :class="a.theme === 'brand' ? 'primary' : 'outline'"
          >{{ a.text }}</a>
          <div class="cmd">
            <code>{{ command }}</code>
            <button type="button" class="copy-btn" :aria-label="copied ? 'Copied' : 'Copy command'" @click="copy">
              <svg v-if="!copied" viewBox="0 0 16 16" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5" /><path d="M10.5 5.5v-2a1.5 1.5 0 0 0-1.5-1.5H4A1.5 1.5 0 0 0 2.5 3.5V9A1.5 1.5 0 0 0 4 10.5h1.5" /></svg>
              <svg v-else viewBox="0 0 16 16" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m3.5 8.5 3 3 6-7" /></svg>
            </button>
            <span class="sr" aria-live="polite">{{ copied ? 'Copied to clipboard' : '' }}</span>
          </div>
        </div>
      </div>
    </section>

    <figure class="frame hero-shot">
      <img class="lt" :src="withBase('/images/console-overview.png')" alt="The Quikcast console overview: live sources, listeners, relays and a listener chart." width="2880" height="1620" fetchpriority="high" />
      <img class="dk" :src="withBase('/images/console-overview-dark.png')" alt="" width="2880" height="1620" loading="lazy" decoding="async" />
    </figure>

    <section class="rows">
      <article v-for="(r, i) in rows" :key="r.title" class="row card" :class="{ flip: i % 2 === 1 }">
        <div class="copy">
          <h2>{{ r.title }}</h2>
          <p>{{ r.body }}</p>
          <a class="more" :href="withBase(r.link)">
            {{ r.cta }}
            <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8h10M9 4l4 4-4 4" /></svg>
          </a>
        </div>
        <figure class="shot">
          <img class="lt" :src="withBase(`/images/${r.image}`)" :alt="r.alt" :width="r.w" :height="r.h" loading="lazy" decoding="async" />
          <img class="dk" :src="withBase(`/images/${r.image.replace('.png', '-dark.png')}`)" alt="" :width="r.w" :height="r.h" loading="lazy" decoding="async" />
        </figure>
      </article>
    </section>

    <section class="stage card" aria-labelledby="flow-title">
      <h2 id="flow-title">How audio flows</h2>
      <HeroSignal />
    </section>

    <section class="api band" aria-labelledby="api-title">
      <div class="api-copy">
        <h2 id="api-title">Built to be automated</h2>
        <p>Control it and watch it from your own software.</p>
        <ul>
          <li v-for="a in api" :key="a.name">
            <a :href="withBase(a.link)"><span class="n">{{ a.name }}</span><span class="t">{{ a.text }}</span></a>
          </li>
        </ul>
      </div>
      <pre class="api-code" aria-label="Example: streaming listener events"><code><span class="c">$ curl -N -H "Authorization: Bearer $TOKEN" \
    http://127.0.0.1:9090/api/events</span>

<span class="k">event:</span> listener.connected
<span class="k">data:</span> {"mount":"/radio.mp3","ip":"203.0.113.9","user_agent":"VLC/3.0"}

<span class="k">event:</span> listener.disconnected
<span class="k">data:</span> {"mount":"/radio.mp3","duration_ms":90336}</code></pre>
    </section>

    <section class="start card" aria-labelledby="start-title">
      <div class="start-copy">
        <h2 id="start-title">On air in a minute</h2>
        <a class="more" :href="withBase('/guide/quickstart')">
          Quickstart
          <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8h10M9 4l4 4-4 4" /></svg>
        </a>
      </div>
      <div class="demo"><Content class="doc-content" /></div>
    </section>

    <section class="topics" aria-labelledby="topics-title">
      <h2 id="topics-title">Browse by task</h2>
      <ul>
        <li v-for="t in topics" :key="t.link">
          <a :href="withBase(t.link)">
            <span class="name">{{ t.title }}</span>
            <span class="go" aria-hidden="true">
              <svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8h10M9 4l4 4-4 4" /></svg>
            </span>
          </a>
        </li>
      </ul>
    </section>

    <section class="closing">
      <h2>Put your station on air.</h2>
      <div class="actions">
        <a class="btn primary" :href="withBase('/guide/quickstart')">Get started</a>
        <a class="btn outline" :href="withBase('/guide/installation')">Install Quikcast</a>
      </div>
    </section>
  </div>
</template>

<style scoped>
/* The landing page is the one place the full StreamAfrica look is used: sun canvas, a blue hero card,
   cream cards, a navy band. Dark mode keeps the blue and swaps the canvas and cards for navy. */
.home {
  --card-bg: var(--cream);
  --card-line: transparent;
  --text: var(--ink);
  --text-2: #2b3963;
  --text-3: #3d4a73;
  --link: var(--ink);
  max-width: 1200px; margin: 0 auto; padding: 16px 32px 112px;
  color: var(--text);
}
.sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }

/* Hero card */
.hero {
  display: flex; flex-direction: column; justify-content: space-between; gap: 72px; min-height: 520px;
  padding: 36px; border-radius: var(--radius-xl); background: #2563eb; color: #fff;
}
.hero-top { display: flex; justify-content: space-between; align-items: flex-start; gap: 16px; }
.tile { display: block; width: 72px; height: 72px; border-radius: 22px; overflow: hidden; }
.tile img { display: block; width: 100%; height: 100%; }
.tag { padding: 6px 14px; border: 2px solid currentColor; border-radius: 999px; font-size: 0.9375rem; font-weight: 700; }
h1 { margin: 0; max-width: 11em; font-size: clamp(2.75rem, 1rem + 6.4vw, 6rem); line-height: 0.98; font-weight: 650; letter-spacing: -0.045em; text-wrap: balance; }
.actions { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; margin-top: 36px; }
.btn {
  display: inline-flex; align-items: center; height: 52px; padding: 0 26px; border-radius: 999px;
  font-size: 1.0625rem; font-weight: 700; text-decoration: none; border: 3px solid transparent;
  transition: opacity 0.15s, transform 0.15s var(--ease-out);
}
.btn:hover { opacity: 0.88; }
.btn:active { transform: scale(0.98); }
.btn.primary { background: #fff; color: #1d4ed8; }
.btn.outline { border-color: currentColor; color: inherit; }
.hero .btn.outline { color: #fff; }

.cmd {
  display: inline-flex; align-items: center; gap: 6px; height: 52px; padding: 0 10px 0 22px;
  border-radius: 999px; background: var(--ink);
}
.cmd code { font-family: var(--font-mono); font-size: 0.875rem; color: var(--cream); background: none; padding: 0; white-space: nowrap; overflow-x: auto; scrollbar-width: none; }
.copy-btn {
  display: inline-grid; place-items: center; width: 34px; height: 34px; border: 0; border-radius: 999px; background: none;
  color: var(--cream); opacity: 0.75; cursor: pointer; transition: background-color 0.15s, opacity 0.15s;
}
.copy-btn:hover { background: rgba(255, 244, 214, 0.15); opacity: 1; }

/* Console screenshots sit in a cream frame. */
.frame, .shot {
  margin: 0; padding: 12px; border-radius: var(--radius-lg); background: var(--card-bg); border: 1px solid var(--card-line);
  box-shadow: 0 24px 40px -24px rgba(13, 27, 61, 0.5);
}
.frame img, .shot img { display: block; width: 100%; height: auto; border-radius: 18px; }
.hero-shot { margin-top: 20px; }
.hero-shot img { aspect-ratio: 16 / 9; object-fit: cover; object-position: top; }

/* Cards */
.card { background: var(--card-bg); border: 1px solid var(--card-line); border-radius: var(--radius-xl); }
.rows { margin-top: 20px; display: grid; gap: 20px; }
.row { display: grid; grid-template-columns: minmax(0, 5fr) minmax(0, 7fr); gap: 48px; align-items: center; padding: 40px; }
.row.flip { grid-template-columns: minmax(0, 7fr) minmax(0, 5fr); }
.row.flip .copy { order: 2; }
.row .shot { background: #fff; box-shadow: 0 16px 32px -20px rgba(13, 27, 61, 0.45); }
h2 { margin: 0; font-size: clamp(2rem, 1.2rem + 2.4vw, 3.25rem); line-height: 1.04; font-weight: 650; letter-spacing: -0.035em; text-wrap: balance; }
.copy p, .start-copy p { margin: 16px 0 0; max-width: 26em; font-size: 1.1875rem; line-height: 1.5; font-weight: 500; color: var(--text-2); text-wrap: pretty; }
.more {
  display: inline-flex; align-items: center; gap: 8px; margin-top: 24px; padding: 10px 18px; border-radius: 999px;
  background: var(--ink); color: var(--cream); font-size: 0.9375rem; font-weight: 700; text-decoration: none; transition: opacity 0.15s;
}
.more:hover { opacity: 0.88; }
.more svg { transition: transform 0.2s var(--ease-out); }
.more:hover svg { transform: translateX(3px); }

/* Illustration */
.stage { margin-top: 20px; padding: 40px 32px 28px; }
.stage h2 { margin-bottom: 24px; }

/* API band */
.band { background: var(--ink); color: var(--cream); border-radius: var(--radius-xl); border: 0; }
.api { margin-top: 20px; display: grid; grid-template-columns: minmax(0, 5fr) minmax(0, 7fr); gap: 48px; align-items: center; padding: 48px; }
.api h2 { color: var(--sun); }
.api-copy p { margin: 16px 0 0; max-width: 26em; font-size: 1.1875rem; line-height: 1.5; font-weight: 500; opacity: 0.85; }
.api-copy ul { list-style: none; margin: 28px 0 0; padding: 0; border-top: 2px solid color-mix(in srgb, currentColor 25%, transparent); }
.api-copy li { border-bottom: 2px solid color-mix(in srgb, currentColor 25%, transparent); }
.api-copy a { display: grid; gap: 2px; padding: 14px 4px; text-decoration: none; color: inherit; transition: padding-left 0.2s var(--ease-out); }
.api-copy a:hover { padding-left: 12px; }
.api-copy .n { font-weight: 700; font-size: 1.0625rem; }
.api-copy .t { font-size: 0.9375rem; opacity: 0.8; }
.api-code { margin: 0; padding: 24px 26px; border-radius: 24px; background: #08122b; color: #e8ecf6; overflow-x: auto; font-family: var(--font-mono); font-size: 0.8125rem; line-height: 1.8; }
.api-code code { font-family: inherit; background: none; padding: 0; color: inherit; }
.api-code .c { color: #8f9ab8; }
.api-code .k { color: var(--sun); }

/* Quickstart (the page's Markdown body) */
.start { margin-top: 20px; display: grid; grid-template-columns: minmax(0, 5fr) minmax(0, 7fr); gap: 48px; align-items: start; padding: 48px; }
.demo :deep(h2) { display: none; }
.demo :deep(p) { margin: 10px 0; font-size: 0.9375rem; color: var(--text-2); }
.demo :deep(div[class*='language-']) { margin: 12px 0; border-radius: 20px; }
.demo :deep(div[class*='language-']:first-of-type) { margin-top: 0; }

/* Browse by task */
.topics { margin-top: 72px; }
.topics h2 { margin-bottom: 24px; }
.topics ul { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: repeat(2, 1fr); gap: 12px; }
.topics a {
  display: grid; grid-template-columns: 1fr auto; align-items: center; gap: 4px 16px; padding: 22px 24px; text-decoration: none; color: inherit;
  background: var(--card-bg); border: 1px solid var(--card-line); border-radius: 28px; transition: transform 0.2s var(--ease-out);
}
.topics a:hover { transform: translateY(-2px); }
.name { font-weight: 700; font-size: 1.25rem; letter-spacing: -0.015em; }
.go { display: grid; place-items: center; width: 38px; height: 38px; border-radius: 999px; background: var(--ink); color: var(--cream); }
.go svg { transition: transform 0.2s var(--ease-out); }
.topics a:hover .go svg { transform: translateX(2px); }

/* Closing */
.closing { margin-top: 72px; padding: 80px 32px; border-radius: var(--radius-xl); background: #2563eb; color: #fff; text-align: center; }
.closing h2 { font-size: clamp(2.25rem, 1rem + 4vw, 4.5rem); max-width: 12em; margin: 0 auto; color: #fff; }
.closing .actions { justify-content: center; margin-top: 32px; }
.closing .btn.outline { color: #fff; }

@media (max-width: 959px) {
  .home { padding: 8px 16px 80px; }
  .hero { min-height: 420px; gap: 48px; padding: 24px; border-radius: 32px; }
  .row, .row.flip, .start, .api { grid-template-columns: minmax(0, 1fr); gap: 28px; padding: 24px; }
  .row.flip .copy { order: 0; }
  .card, .band, .closing { border-radius: 32px; }
  .stage { padding: 28px 14px 20px; }
  .topics { margin-top: 56px; }
  .topics ul { grid-template-columns: 1fr; }
  .closing { margin-top: 56px; padding: 56px 20px; }
  .cmd { width: 100%; min-width: 0; justify-content: space-between; }
  .cmd code { font-size: 0.8125rem; }
  .btn { flex: 1 1 auto; justify-content: center; }
}
@media (max-width: 600px) {
  .hero { padding: 20px; min-height: 0; }
  h1 { font-size: clamp(2.25rem, 12vw, 3.25rem); }
  .btn { height: 48px; font-size: 1rem; }
}

@media (prefers-reduced-motion: reduce) {
  .more svg, .go svg, .topics a, .api-copy a, .btn { transition: none; }
}
</style>

<style>
html.dark .home {
  --card-bg: var(--bg-soft);
  --card-line: var(--line);
  --text: #eef1f8;
  --text-2: #b4bcd2;
  --text-3: #8f9ab8;
  --link: var(--sun);
}
html.dark .home .row .shot { background: var(--bg); }
html.dark .home .more { background: var(--sun); color: var(--ink); }
html.dark .home .band { background: var(--sun); color: var(--ink); }
html.dark .home .api h2 { color: var(--ink); }
html.dark .home .api-code { background: var(--ink); }
html.dark .home .go { background: var(--sun); color: var(--ink); }
/* Screenshots follow the site theme: the dark capture replaces the light one. */
.home img.dk { display: none; }
html.dark .home img.dk { display: block; }
html.dark .home img.lt { display: none; }
</style>
