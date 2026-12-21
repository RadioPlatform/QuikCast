<script setup lang="ts">
import { computed } from 'vue'
import { Content, useData, withBase } from 'vitepress'

type Action = { theme?: 'brand' | 'alt'; text: string; link: string }
type Topic = { title: string; details: string; link: string }

const { frontmatter } = useData()
const hero = computed(() => frontmatter.value.hero as { actions?: Action[] })
const topics = computed(() => (frontmatter.value.features ?? []) as Topic[])
</script>

<template>
  <div class="home">
    <section class="top">
      <div>
        <h1>Quikcast documentation</h1>
        <div class="about">
          <p>Encoders publish to named mounts, such as <code>/radio.mp3</code>, over the Icecast source protocol. Listeners play a mount over HTTP, and the audio passes through without being re-encoded.</p>
          <p>HLS and MPEG-DASH are served from segments your own producer uploads through a private ingest API or writes to a directory. Quikcast does not create them.</p>
        </div>
        <div class="actions">
          <a
            v-for="a in hero.actions ?? []"
            :key="a.link"
            :href="withBase(a.link)"
            class="btn"
            :class="a.theme === 'brand' ? 'primary' : 'plain'"
          >{{ a.text }}</a>
        </div>
      </div>
      <div class="demo"><Content class="doc-content" /></div>
    </section>

    <ul class="topics">
      <li v-for="t in topics" :key="t.link">
        <a :href="withBase(t.link)">
          <span class="name">{{ t.title }}</span>
          <span class="details">{{ t.details }}</span>
        </a>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.home { max-width: 1040px; margin: 0 auto; padding: 64px 32px 96px; }
.top { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 56px; align-items: start; }
h1 { margin: 0; font-size: clamp(2.25rem, 1.4rem + 2.6vw, 3.25rem); line-height: 1.06; font-weight: 650; letter-spacing: -0.035em; text-wrap: balance; }
.actions { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 24px; }
.btn {
  display: inline-flex; align-items: center; height: 40px; padding: 0 16px; border: 1px solid transparent; border-radius: var(--radius-sm);
  font-size: 0.9375rem; font-weight: 550; text-decoration: none; transition: background-color 0.15s, border-color 0.15s;
}
.btn.primary { background: var(--brand); color: var(--on-brand); }
.btn.primary:hover { background: var(--brand-hover); }
.btn.plain { border-color: var(--line-strong); color: var(--text); }
.btn.plain:hover { border-color: var(--text-3); background: var(--bg-soft); }

.about { margin-top: 20px; color: var(--text-2); }
.about p { margin: 0 0 12px; }
.about code { font-family: var(--font-mono); font-size: 0.86em; padding: 2px 5px; border-radius: 5px; background: var(--bg-sunken); color: var(--text); }

/* Quickstart (the page's Markdown body) */
.demo :deep(h2) { margin: 0 0 12px; padding: 0; border: 0; font-size: 1.1875rem; }
.demo :deep(p) { margin: 10px 0; font-size: 0.9375rem; color: var(--text-2); }
.demo :deep(div[class*='language-']) { margin: 10px 0; }

.topics { list-style: none; margin: 64px 0 0; padding: 0; display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); column-gap: 48px; }
.topics li { border-top: 1px solid var(--line); }
.topics a { display: grid; gap: 2px; padding: 18px 0; text-decoration: none; color: inherit; }
.name { font-weight: 600; color: var(--text); }
.topics a:hover .name { color: var(--brand-text); }
.details { font-size: 0.9375rem; color: var(--text-2); }

@media (max-width: 959px) {
  .home { padding: 32px 20px 72px; }
  .top { grid-template-columns: minmax(0, 1fr); gap: 40px; }
  .topics { margin-top: 48px; grid-template-columns: minmax(0, 1fr); }
}
</style>
