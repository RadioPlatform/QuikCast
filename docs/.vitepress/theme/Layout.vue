<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { Content, useData, useRoute, withBase } from 'vitepress'
import NavBar from './components/NavBar.vue'
import Sidebar from './components/Sidebar.vue'
import Outline from './components/Outline.vue'
import Home from './components/Home.vue'
import NotFound from './components/NotFound.vue'
import { useDocBehaviors, useOutline, useSidebar } from './composables'

const { page, frontmatter, theme, lang } = useData()
const route = useRoute()
const { groups, prev, next } = useSidebar()
const { headings, active } = useOutline()
useDocBehaviors()

const isHome = computed(() => frontmatter.value.layout === 'home')
const notFound = computed(() => page.value.isNotFound)
const isDoc = computed(() => !isHome.value && !notFound.value)
const hasRail = computed(() => isDoc.value && groups.value.length > 0 && frontmatter.value.sidebar !== false)
const wide = computed(() => frontmatter.value.aside === false)
const showOutline = computed(() => isDoc.value && !wide.value && frontmatter.value.outline !== false)
const footer = computed(() => theme.value.footer as { message?: string } | undefined)

// Mobile drawer
const menuOpen = ref(false)
watch(() => route.path, () => (menuOpen.value = false))
watch(menuOpen, async (open) => {
  document.documentElement.classList.toggle('no-scroll', open)
  if (open) {
    await nextTick()
    document.querySelector<HTMLElement>('.sidebar.open a')?.focus()
  }
})
onMounted(() => {
  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape' && menuOpen.value) {
      menuOpen.value = false
      document.querySelector<HTMLElement>('.nav .menu')?.focus()
    }
  }
  window.addEventListener('keydown', onKey)
  onUnmounted(() => window.removeEventListener('keydown', onKey))
})

// "Last updated" is formatted on the client so it matches the reader's locale without a hydration mismatch.
const updated = ref('')
const stamp = computed(() => page.value.lastUpdated)
const formatUpdated = () => {
  updated.value = stamp.value ? new Intl.DateTimeFormat(lang.value, { dateStyle: 'medium' }).format(new Date(stamp.value)) : ''
}
onMounted(formatUpdated)
watch(stamp, formatUpdated)
</script>

<template>
  <div class="shell" :class="{ 'home-page': isHome }">
    <a class="skip" href="#main">Skip to content</a>
    <NavBar :menu-open="menuOpen" @menu="menuOpen = !menuOpen" />

    <div class="frame" :class="{ 'has-rail': hasRail }">
      <Sidebar :open="menuOpen" />
      <div v-if="menuOpen" class="scrim" @click="menuOpen = false" />

      <main id="main" class="main" tabindex="-1">
        <NotFound v-if="notFound" />
        <Home v-else-if="isHome" />
        <div v-else class="docs" :class="{ wide, 'with-outline': showOutline }">
          <article class="doc">
            <Content class="doc-content" />

            <footer class="doc-foot">
              <p v-if="updated" class="updated">Last updated <time :datetime="new Date(stamp).toISOString()">{{ updated }}</time></p>
              <nav v-if="prev || next" class="pager" aria-label="Previous and next page">
                <a v-if="prev" class="prev" :href="withBase(prev.link ?? '/')">
                  <span class="dir">Previous</span>
                  <span class="label">{{ prev.text }}</span>
                </a>
                <a v-if="next" class="next" :href="withBase(next.link ?? '/')">
                  <span class="dir">Next</span>
                  <span class="label">{{ next.text }}</span>
                </a>
              </nav>
            </footer>
          </article>
          <aside v-if="showOutline" class="aside"><Outline :headings="headings" :active="active" /></aside>
        </div>
      </main>
    </div>

    <footer v-if="footer?.message" class="site-foot">
      <div class="foot-inner">
        <p>{{ footer.message }}</p>
        <nav class="foot-links" aria-label="Elsewhere">
          <a href="https://streamafrica.net/products/quikcast" target="_blank" rel="noopener">StreamAfrica</a>
          <a href="https://github.com/radioPlatform/quikcast" target="_blank" rel="noopener">GitHub</a>
          <a :href="withBase('/changelog')">Changelog</a>
        </nav>
      </div>
    </footer>
  </div>
</template>

<style scoped>
.shell { min-height: 100vh; display: flex; flex-direction: column; }
.shell.home-page { background: var(--canvas); }
.skip {
  position: fixed; left: 12px; top: -60px; z-index: 100; padding: 8px 14px; border-radius: var(--radius-sm);
  background: var(--brand); color: var(--on-brand); font-weight: 550; text-decoration: none; transition: top 0.15s;
}
.skip:focus { top: 12px; }

.frame { flex: 1; width: 100%; max-width: 1400px; margin: 0 auto; display: grid; grid-template-columns: minmax(0, 1fr); }
.frame.has-rail { grid-template-columns: var(--sidebar-w) minmax(0, 1fr); }
.main { min-width: 0; outline: none; }
.scrim { position: fixed; inset: var(--nav-h) 0 0; z-index: 45; background: var(--vp-backdrop-bg-color); }

.docs { display: grid; grid-template-columns: minmax(0, 1fr); padding: 48px 40px 96px; }
.docs.with-outline { grid-template-columns: minmax(0, 720px) var(--outline-w); gap: 56px; justify-content: center; }
.docs:not(.with-outline) .doc { max-width: 720px; margin: 0 auto; width: 100%; }
.docs.wide .doc { max-width: 1040px; }
.aside { min-width: 0; }

.doc-foot { margin-top: 72px; }
.updated { margin: 0 0 20px; font-size: 0.8125rem; color: var(--text-3); }
.pager { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
.pager a {
  display: flex; flex-direction: column; gap: 2px; padding: 16px 20px; text-decoration: none;
  border: 1px solid var(--line); border-radius: 20px; transition: border-color 0.15s, background-color 0.15s;
}
.pager a:hover { border-color: var(--brand); background: var(--bg-soft); }
.pager .next { grid-column: 2; text-align: right; }
.pager .prev:only-child { grid-column: 1; }
.dir { font-size: 0.75rem; color: var(--text-3); }
.label { font-weight: 600; color: var(--brand-text); }

.site-foot { margin-top: 24px; }
.home-page .site-foot { margin-top: 0; }
.foot-inner {
  max-width: 1400px; margin: 0 auto; padding: 28px 24px 40px; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px 24px;
  border-top: 1px solid var(--line);
}
.home-page .foot-inner { border-top-color: color-mix(in srgb, var(--text) 18%, transparent); }
.site-foot p { margin: 0; font-size: 0.875rem; color: var(--text-2); }
.foot-links { display: flex; flex-wrap: wrap; gap: 4px; }
.foot-links a { padding: 6px 14px; border-radius: 999px; font-size: 0.875rem; font-weight: 550; color: var(--text); text-decoration: none; transition: background-color 0.15s; }
.foot-links a:hover { background: var(--pill-bg); color: var(--pill-fg); }
.foot-links a[target='_blank']::after { content: '↗'; margin-left: 4px; font-size: 0.8em; }

@media (max-width: 1199px) {
  .docs.with-outline { grid-template-columns: minmax(0, 720px); }
  .aside { display: none; }
}
@media (max-width: 959px) {
  .frame.has-rail { grid-template-columns: minmax(0, 1fr); }
  .docs { padding: 32px 20px 72px; }
  .pager { grid-template-columns: 1fr; }
  .pager .next { grid-column: 1; }
  .foot-inner { padding: 24px 20px 32px; }
}
</style>

<style>
html.no-scroll { overflow: hidden; }
</style>
