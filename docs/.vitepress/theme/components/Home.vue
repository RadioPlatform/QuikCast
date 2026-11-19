<script setup lang="ts">
import { computed } from 'vue'
import { Content, useData, withBase } from 'vitepress'

type Action = { theme?: 'brand' | 'alt'; text: string; link: string }
type Topic = { title: string; details: string; link: string; linkText?: string }

const { frontmatter } = useData()
const hero = computed(() => frontmatter.value.hero as { text: string; tagline?: string; actions?: Action[] })
const topics = computed(() => (frontmatter.value.features ?? []) as Topic[])
const facts = computed(() => (frontmatter.value.facts ?? []) as { label: string; value: string }[])
</script>

<template>
  <div class="home">
    <section class="hero">
      <div class="copy">
        <h1>{{ hero.text }}</h1>
        <p v-if="hero.tagline" class="tagline">{{ hero.tagline }}</p>
        <dl v-if="facts.length" class="facts">
          <div v-for="f in facts" :key="f.label"><dt>{{ f.label }}</dt><dd>{{ f.value }}</dd></div>
        </dl>
        <div class="actions">
          <a
            v-for="(a, i) in hero.actions ?? []"
            :key="a.link"
            :href="withBase(a.link)"
            class="btn"
            :class="a.theme === 'brand' ? 'primary' : i === 1 ? 'plain' : 'text'"
          >{{ a.text }}</a>
        </div>
      </div>
      <div class="demo"><Content class="doc-content" /></div>
    </section>

    <section class="topics" aria-labelledby="topics-title">
      <h2 id="topics-title">Browse by task</h2>
      <ul>
        <li v-for="t in topics" :key="t.link">
          <a :href="withBase(t.link)">
            <span class="name">{{ t.title }}</span>
            <span class="desc">{{ t.details }}</span>
            <span class="go">{{ t.linkText ?? 'Read' }}
              <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8h10M9 4l4 4-4 4" /></svg>
            </span>
          </a>
        </li>
      </ul>
    </section>
  </div>
</template>

<style scoped>
.home { max-width: 1200px; margin: 0 auto; padding: 72px 32px 112px; }

.hero { display: grid; grid-template-columns: minmax(0, 1.15fr) minmax(0, 1fr); gap: 56px; align-items: start; }
h1 {
  margin: 0; font-size: clamp(2.25rem, 1.4rem + 2.6vw, 3.25rem); line-height: 1.06; font-weight: 650;
  letter-spacing: -0.035em; text-wrap: balance;
}
.tagline { margin: 22px 0 0; max-width: 34em; font-size: 1.125rem; line-height: 1.65; color: var(--text-2); text-wrap: pretty; }
.actions { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 32px; }
.btn {
  display: inline-flex; align-items: center; height: 40px; padding: 0 16px; border-radius: var(--radius-sm);
  font-size: 0.9375rem; font-weight: 550; text-decoration: none; border: 1px solid transparent;
  transition: background-color 0.15s, border-color 0.15s, color 0.15s;
}
.btn.primary { background: var(--brand); color: var(--on-brand); }
.btn.primary:hover { background: var(--brand-hover); }
.btn.plain { border-color: var(--line-strong); color: var(--text); background: var(--bg); }
.btn.plain:hover { border-color: var(--text-3); background: var(--bg-soft); }
.btn.text { padding: 0 6px; color: var(--brand-text); }
.btn.text:hover { text-decoration: underline; text-underline-offset: 3px; }
.facts {
  margin: 24px 0 0; padding: 4px 14px; max-width: 34em; border: 1px solid var(--line); border-radius: var(--radius-sm);
  background: var(--bg-soft); font-size: 0.8125rem; line-height: 1.7;
}
.facts div { display: flex; gap: 12px; padding: 4px 0; }
.facts div + div { border-top: 1px solid var(--line); }
.facts dt { flex: none; width: 4.5rem; color: var(--text-3); }
.facts dd { margin: 0; font-family: var(--font-mono); font-weight: 500; color: var(--text); }

/* The right column is the real quickstart (the page's Markdown body). */
.demo :deep(h2) { margin: 0 0 6px; padding: 0; border: 0; font-size: 1.0625rem; }
.demo :deep(h2 .header-anchor) { display: none; }
.demo :deep(p) { margin: 10px 0; font-size: 0.9375rem; color: var(--text-2); }
.demo :deep(div[class*='language-']) { margin: 12px 0; }

.topics { margin-top: 104px; }
.topics h2 { margin: 0 0 16px; font-size: 1.5rem; font-weight: 600; letter-spacing: -0.015em; }
.topics ul { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: 1fr 1fr; column-gap: 48px; border-top: 1px solid var(--line); }
.topics li { border-bottom: 1px solid var(--line); }
.topics a {
  display: grid; grid-template-columns: 1fr auto; gap: 4px 16px; padding: 20px 4px; text-decoration: none; color: inherit;
  transition: background-color 0.15s;
}
.topics a:hover { background: var(--bg-soft); }
.name { grid-column: 1; font-weight: 600; font-size: 1.0625rem; letter-spacing: -0.005em; }
.desc { grid-column: 1 / -1; color: var(--text-2); font-size: 0.9375rem; line-height: 1.6; text-wrap: pretty; max-width: 36em; }
.go { grid-row: 1; grid-column: 2; display: inline-flex; align-items: center; gap: 6px; font-size: 0.875rem; font-weight: 500; color: var(--brand-text); white-space: nowrap; }
.go svg { transition: transform 0.2s var(--ease-out); }
.topics a:hover .go svg { transform: translateX(3px); }

@media (max-width: 959px) {
  .home { padding: 40px 20px 80px; }
  .hero { grid-template-columns: minmax(0, 1fr); gap: 40px; }
  .topics { margin-top: 72px; }
  .topics ul { grid-template-columns: 1fr; }
  .btn.primary, .btn.plain { flex: 1 1 auto; justify-content: center; }
}
</style>
