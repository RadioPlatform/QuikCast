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
      <h1>The modern live audio streaming server.</h1>
    <div class="lede">
      <div class="actions">
        <a
          v-for="(a, i) in hero.actions ?? []"
          :key="a.link"
          :href="withBase(a.link)"
          class="btn"
          :class="a.theme === 'brand' ? 'primary' : i === 1 ? 'plain' : 'text'"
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
      <figure class="hero-shot">
        <img class="lt" :src="withBase('/images/console-overview.png')" alt="The Quikcast console overview: live sources, listeners, relays and a listener chart." width="2880" height="1620" fetchpriority="high" />
        <img class="dk" :src="withBase('/images/console-overview-dark.png')" alt="" width="2880" height="1620" loading="lazy" decoding="async" />
      </figure>
    </section>

    <section class="rows">
      <article v-for="(r, i) in rows" :key="r.title" class="row" :class="{ flip: i % 2 === 1 }">
        <div class="copy">
          <h2>{{ r.title }}</h2>
          <p>{{ r.body }}</p>
          <a class="more" :href="withBase(r.link)">
            {{ r.cta }}
            <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8h10M9 4l4 4-4 4" /></svg>
          </a>
        </div>
        <figure class="shot">
          <img class="lt" :src="withBase(`/images/${r.image}`)" :alt="r.alt" :width="r.w" :height="r.h" loading="lazy" decoding="async" />
          <img class="dk" :src="withBase(`/images/${r.image.replace('.png', '-dark.png')}`)" alt="" :width="r.w" :height="r.h" loading="lazy" decoding="async" />
        </figure>
      </article>
    </section>

    <section class="api" aria-labelledby="api-title">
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

    <section class="stage" aria-labelledby="flow-title">
      <h2 id="flow-title">How audio flows</h2>
      <HeroSignal />
    </section>

    <section class="start" aria-labelledby="start-title">
      <div class="start-copy">
        <h2 id="start-title">On air in a minute</h2>
        <a class="more" :href="withBase('/guide/quickstart')">
          Quickstart
          <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8h10M9 4l4 4-4 4" /></svg>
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
              <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8h10M9 4l4 4-4 4" /></svg>
            </span>
          </a>
        </li>
      </ul>
    </section>

    <section class="closing">
      <h2>Put your station on air.</h2>
      <div class="actions">
        <a class="btn primary" :href="withBase('/guide/quickstart')">Get started</a>
        <a class="btn plain" :href="withBase('/guide/installation')">Install Quikcast</a>
      </div>
    </section>
  </div>
</template>

<style scoped>
.home { max-width: 1200px; margin: 0 auto; padding: 44px 32px 112px; }
.sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }

/* Hero */
.hero { text-align: center; }
h1 { margin: 0 auto; max-width: 16em; font-size: clamp(2.25rem, 1.1rem + 3.4vw, 3.75rem); line-height: 1.05; font-weight: 650; letter-spacing: -0.035em; text-wrap: balance; }
.hero .lede { margin-top: 28px; }
.hero-shot { margin: 56px auto 0; max-width: 1000px; border: 1px solid var(--line-strong); border-radius: 12px; overflow: hidden; box-shadow: 0 32px 64px -32px rgba(18, 21, 28, 0.35), 0 2px 6px rgba(18, 21, 28, 0.06); background: var(--bg-soft); text-align: left; }
.hero-shot img { display: block; width: 100%; height: auto; aspect-ratio: 16 / 9; object-fit: cover; object-position: top; }
.lede { margin: 32px auto 0; text-align: center; }
.lede .actions { justify-content: center; margin-top: 0; }
.actions { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; margin-top: 20px; }
.btn {
  display: inline-flex; align-items: center; height: 42px; padding: 0 18px; border-radius: var(--radius-sm);
  font-size: 0.9375rem; font-weight: 550; text-decoration: none; border: 1px solid transparent;
  transition: background-color 0.15s, border-color 0.15s, color 0.15s;
}
.btn.primary { background: var(--brand); color: var(--on-brand); }
.btn.primary:hover { background: var(--brand-hover); }
.btn.plain { border-color: var(--line-strong); color: var(--text); background: var(--bg); }
.btn.plain:hover { border-color: var(--text-3); background: var(--bg-soft); }
.btn.text { padding: 0 6px; color: var(--brand-text); }
.btn.text:hover { text-decoration: underline; text-underline-offset: 3px; }

.cmd {
  position: relative; display: inline-flex; align-items: center; gap: 6px; height: 42px; padding: 0 6px 0 14px;
  border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--bg-soft);
}
.cmd code { font-family: var(--font-mono); font-size: 0.8125rem; color: var(--text-2); background: none; padding: 0; }
.copy-btn {
  display: inline-grid; place-items: center; width: 30px; height: 30px; border: 0; border-radius: 5px; background: none;
  color: var(--text-3); cursor: pointer; transition: background-color 0.15s, color 0.15s;
}
.copy-btn:hover { background: var(--bg-sunken); color: var(--text); }

/* Illustration */
.stage h2 { margin-bottom: 20px; }
.stage {
  margin-top: 128px; padding: 32px 32px 20px; border: 1px solid var(--line); border-radius: 14px; background-color: var(--bg-soft);
  background-image: radial-gradient(ellipse 50% 60% at 50% 45%, var(--brand-soft), transparent 70%), radial-gradient(var(--line-strong) 1px, transparent 1.2px);
  background-size: auto, 22px 22px; background-position: 0 0, -4px -4px;
}

/* Feature rows */
.rows { margin-top: 120px; display: grid; gap: 112px; }
.row { display: grid; grid-template-columns: minmax(0, 5fr) minmax(0, 7fr); gap: 64px; align-items: center; }
.row.flip { grid-template-columns: minmax(0, 7fr) minmax(0, 5fr); }
.row.flip .copy { order: 2; }
h2 { margin: 0; font-size: clamp(1.625rem, 1.2rem + 1.2vw, 2.125rem); line-height: 1.15; font-weight: 620; letter-spacing: -0.025em; text-wrap: balance; }
.copy p, .start-copy p { margin: 16px 0 0; max-width: 30em; font-size: 1.0625rem; line-height: 1.7; color: var(--text-2); text-wrap: pretty; }
.more {
  display: inline-flex; align-items: center; gap: 6px; margin-top: 22px; font-size: 0.9375rem; font-weight: 550; color: var(--brand-text); text-decoration: none;
}
.more svg { transition: transform 0.2s var(--ease-out); }
.more:hover { text-decoration: underline; text-underline-offset: 3px; }
.more:hover svg { transform: translateX(3px); }
.shot { margin: 0; border: 1px solid var(--line-strong); border-radius: 12px; overflow: hidden; box-shadow: 0 24px 48px -24px rgba(18, 21, 28, 0.25), 0 2px 6px rgba(18, 21, 28, 0.05); background: var(--bg-soft); }
.shot img { display: block; width: 100%; height: auto; }


/* API */
.api { margin-top: 128px; display: grid; grid-template-columns: minmax(0, 5fr) minmax(0, 7fr); gap: 64px; align-items: center; }
.api-copy p { margin: 16px 0 0; max-width: 30em; font-size: 1.0625rem; line-height: 1.7; color: var(--text-2); }
.api-copy ul { list-style: none; margin: 28px 0 0; padding: 0; border-top: 1px solid var(--line); }
.api-copy li { border-bottom: 1px solid var(--line); }
.api-copy a { display: grid; gap: 2px; padding: 14px 2px; text-decoration: none; color: inherit; transition: background-color 0.15s; }
.api-copy a:hover { background: var(--bg-soft); }
.api-copy .n { font-weight: 600; }
.api-copy .t { font-size: 0.9375rem; color: var(--text-2); }
.api-code { margin: 0; padding: 22px 24px; border: 1px solid var(--line-strong); border-radius: 12px; background: var(--bg-soft); overflow-x: auto; font-family: var(--font-mono); font-size: 0.8125rem; line-height: 1.8; color: var(--text); }
.api-code code { font-family: inherit; background: none; padding: 0; }
.api-code .c { color: var(--text-3); }
.api-code .k { color: var(--brand-text); }

/* Quickstart (the page's Markdown body) */
.start { margin-top: 128px; display: grid; grid-template-columns: minmax(0, 5fr) minmax(0, 7fr); gap: 64px; align-items: start; }
.demo :deep(h2) { display: none; }
.demo :deep(p) { margin: 10px 0; font-size: 0.9375rem; color: var(--text-2); }
.demo :deep(div[class*='language-']) { margin: 12px 0; }
.demo :deep(div[class*='language-']:first-of-type) { margin-top: 0; }

/* Browse by task */
.topics { margin-top: 128px; }
.topics h2 { margin-bottom: 20px; }
.topics ul { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: 1fr 1fr; column-gap: 48px; border-top: 1px solid var(--line); }
.topics li { border-bottom: 1px solid var(--line); }
.topics a {
  display: grid; grid-template-columns: 1fr auto; align-items: center; gap: 4px 16px; padding: 18px 4px; text-decoration: none; color: inherit;
  transition: background-color 0.15s;
}
.topics a:hover { background: var(--bg-soft); }
.name { grid-column: 1; font-weight: 600; font-size: 1.0625rem; letter-spacing: -0.005em; }
.go { grid-row: 1; grid-column: 2; display: inline-flex; align-items: center; gap: 6px; font-size: 0.875rem; font-weight: 500; color: var(--brand-text); white-space: nowrap; }
.go svg { transition: transform 0.2s var(--ease-out); }
.topics a:hover .go svg { transform: translateX(3px); }

/* Closing */
.closing { margin-top: 128px; padding: 72px 32px; border: 1px solid var(--line); border-radius: 14px; background: var(--bg-soft); text-align: center; }
.closing .actions { justify-content: center; margin-top: 28px; }

@media (max-width: 959px) {
  .home { padding: 36px 20px 80px; }
  .stage { margin-top: 88px; padding: 20px 14px 18px; }
  .hero-shot { margin-top: 36px; }
  .rows { margin-top: 80px; gap: 72px; }
  .row, .row.flip, .start, .api { grid-template-columns: minmax(0, 1fr); gap: 28px; }
  .row.flip .copy { order: 0; }
  .start, .topics, .closing, .api { margin-top: 88px; }
  .topics ul { grid-template-columns: 1fr; }
  .closing { padding: 48px 20px; }
  .cmd { margin-left: 0; width: 100%; justify-content: space-between; }
  .btn.primary, .btn.plain { flex: 1 1 auto; justify-content: center; }
}

@media (prefers-reduced-motion: reduce) {
  .more svg, .go svg { transition: none; }
}
</style>

<style>
/* Screenshots follow the site theme: the dark capture replaces the light one. */
.home img.dk { display: none; }
html.dark .home img.dk { display: block; }
html.dark .home img.lt { display: none; }
</style>
