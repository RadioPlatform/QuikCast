<script setup lang="ts">
import { computed, defineAsyncComponent, onMounted, onUnmounted, ref } from 'vue'
import { useData, withBase } from 'vitepress'
import { isExternal, useNavActive, useTheme, type NavItem } from '../composables'

defineProps<{ menuOpen: boolean }>()
defineEmits<{ (e: 'menu'): void }>()

const { theme } = useData()
const { pref, set: setTheme } = useTheme()
const modes = [
  { id: 'light', label: 'Light theme' },
  { id: 'system', label: 'System theme' },
  { id: 'dark', label: 'Dark theme' },
] as const
const navActive = useNavActive()
const links = computed(() => (theme.value.nav ?? []) as NavItem[])
const logo = computed(() => theme.value.logo as { light: string; dark: string; alt?: string } | undefined)

// The search dialog is VitePress's own local-search box, loaded only when first opened.
const SearchBox = defineAsyncComponent(() => import('vitepress/dist/client/theme-default/components/VPLocalSearchBox.vue'))
const searchOpen = ref(false)
const openSearch = () => (searchOpen.value = true)
const shortcut = ref('Ctrl K')

const isTyping = (e: KeyboardEvent) => {
  const el = e.target as HTMLElement
  return el?.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(el?.tagName)
}
const onKey = (e: KeyboardEvent) => {
  if ((e.key.toLowerCase() === 'k' && (e.metaKey || e.ctrlKey)) || (e.key === '/' && !isTyping(e))) {
    e.preventDefault()
    openSearch()
  }
}
onMounted(() => {
  if (/Mac|iPhone|iPad/.test(navigator.platform)) shortcut.value = '⌘ K'
  window.addEventListener('keydown', onKey)
})
onUnmounted(() => window.removeEventListener('keydown', onKey))
</script>

<template>
  <header class="nav">
    <div class="nav-inner">
      <button type="button" class="icon-btn menu" :aria-expanded="menuOpen" aria-label="Menu" @click="$emit('menu')">
        <svg viewBox="0 0 20 20" width="20" height="20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true">
          <path v-if="!menuOpen" d="M3 6h14M3 10h14M3 14h14" />
          <path v-else d="M5 5l10 10M15 5 5 15" />
        </svg>
      </button>

      <a class="brand" :href="withBase('/')" aria-label="Quikcast home">
        <img v-if="logo" class="logo logo-light" :src="withBase(logo.light)" :alt="logo.alt ?? 'Quikcast'" height="22" />
        <img v-if="logo" class="logo logo-dark" :src="withBase(logo.dark)" alt="" height="22" />
      </a>

      <nav class="links" aria-label="Main">
        <a
          v-for="item in links"
          :key="item.text"
          :href="isExternal(item.link) ? item.link : withBase(item.link ?? '/')"
          :class="{ active: navActive(item) }"
          :aria-current="navActive(item) ? 'page' : undefined"
          :target="item.target"
          :rel="item.rel"
        >
          {{ item.text }}
        </a>
      </nav>

      <div class="tools">
        <button type="button" class="search" aria-label="Search the documentation" @click="openSearch">
          <svg viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true">
            <circle cx="9" cy="9" r="5.5" />
            <path d="m13.2 13.2 3.3 3.3" />
          </svg>
          <span class="search-label">Search</span>
          <kbd>{{ shortcut }}</kbd>
        </button>
        <a class="icon-btn" href="https://github.com/radioPlatform/quikcast" target="_blank" rel="noopener" aria-label="Quikcast on GitHub" title="GitHub">
          <svg viewBox="0 0 16 16" width="18" height="18" fill="currentColor" aria-hidden="true">
            <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0 0 16 8c0-4.42-3.58-8-8-8Z" />
          </svg>
        </a>
        <div class="theme" role="radiogroup" aria-label="Color theme">
          <button
            v-for="m in modes"
            :key="m.id"
            type="button"
            role="radio"
            class="theme-btn"
            :data-mode="m.id"
            :aria-checked="pref === m.id"
            :aria-label="m.label"
            :title="m.label"
            @click="setTheme(m.id)"
          >
            <svg v-if="m.id === 'light'" viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true">
              <circle cx="10" cy="10" r="3.4" />
              <path d="M10 2.5v1.6M10 15.9v1.6M2.5 10h1.6M15.9 10h1.6M4.7 4.7l1.1 1.1M14.2 14.2l1.1 1.1M15.3 4.7l-1.1 1.1M5.8 14.2l-1.1 1.1" />
            </svg>
            <svg v-else-if="m.id === 'system'" viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <rect x="2.5" y="3.5" width="15" height="10" rx="1.8" />
              <path d="M7 17h6M10 13.5V17" />
            </svg>
            <svg v-else viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M16.5 11.6A6.6 6.6 0 0 1 8.4 3.5a6.6 6.6 0 1 0 8.1 8.1Z" />
            </svg>
          </button>
        </div>
      </div>
    </div>
  </header>

  <SearchBox v-if="searchOpen" @close="searchOpen = false" />
</template>

<style scoped>
.nav { position: sticky; top: 0; z-index: 40; height: var(--nav-h); background: var(--bg); border-bottom: 1px solid var(--line); }
.nav-inner { max-width: 1400px; height: 100%; margin: 0 auto; padding: 0 24px; display: flex; align-items: center; gap: 28px; }
.brand { display: flex; align-items: center; flex: none; }
.logo { display: block; height: 22px; width: auto; border: 0; margin: 0; box-shadow: none; border-radius: 0; }
.logo-dark { display: none; }

.links { display: flex; align-items: center; gap: 4px; flex: 1; min-width: 0; }
.links a {
  padding: 7px 14px; border-radius: 999px; font-size: 0.9375rem; font-weight: 600;
  color: var(--text-2); text-decoration: none; white-space: nowrap; transition: color 0.15s, background-color 0.15s;
}
.links a:hover { color: var(--text); background: color-mix(in srgb, var(--text) 8%, transparent); }
.links a.active { color: var(--pill-fg); background: var(--pill-bg); }
.links a[target='_blank']::after { content: '↗'; margin-left: 4px; font-size: 0.8em; color: var(--text-3); }

.tools { display: flex; align-items: center; gap: 8px; margin-left: auto; }
.search {
  display: flex; align-items: center; gap: 8px; height: 38px; padding: 0 8px 0 14px; cursor: pointer;
  background: var(--bg-soft); border: 1px solid var(--line-strong); border-radius: 999px;
  color: var(--text-3); font-size: 0.875rem; transition: border-color 0.15s, color 0.15s;
}
.search:hover { border-color: var(--line-strong); color: var(--text-2); }
.search-label { min-width: 110px; text-align: left; }
.search kbd { font-family: var(--font-mono); font-size: 0.6875rem; padding: 2px 7px; border: 1px solid var(--line-strong); border-radius: 999px; background: var(--bg); color: var(--text-3); }

.icon-btn {
  display: grid; place-items: center; width: 38px; height: 38px; padding: 0; cursor: pointer;
  background: none; border: 1px solid transparent; border-radius: 999px; color: var(--text-2);
  transition: background-color 0.15s, color 0.15s;
}
.icon-btn:hover { background: color-mix(in srgb, var(--text) 8%, transparent); color: var(--text); }
a.icon-btn { text-decoration: none; }
.menu { display: none; margin-left: -8px; }

.theme { display: flex; gap: 2px; padding: 3px; border: 1px solid var(--line-strong); border-radius: 999px; background: var(--bg-soft); }
.theme-btn {
  display: grid; place-items: center; width: 30px; height: 30px; padding: 0; cursor: pointer;
  background: none; border: 0; border-radius: 999px; color: var(--text-3); transition: background-color 0.15s, color 0.15s;
}
.theme-btn:hover { color: var(--text); }
/* Active state follows the attribute set by the inline head script, so there is no flicker before hydration. */

@media (max-width: 959px) {
  .menu { display: grid; }
  .links { display: none; }
  .nav-inner { gap: 12px; padding: 0 16px; }
  .search { margin-left: auto; width: 38px; padding: 0; justify-content: center; background: none; border-color: transparent; color: var(--text-2); }
  .search:hover { background: color-mix(in srgb, var(--text) 8%, transparent); color: var(--text); border-color: transparent; }
  .search-label, .search kbd { display: none; }
  .tools { margin-left: auto; }
  .tools .search { margin-left: 0; }
}
</style>

<style>
html[data-theme='light'] .nav .theme-btn[data-mode='light'],
html[data-theme='system'] .nav .theme-btn[data-mode='system'],
html[data-theme='dark'] .nav .theme-btn[data-mode='dark'] { background: var(--pill-bg); color: var(--pill-fg); }
.home-page .nav { background: var(--canvas); border-bottom-color: transparent; }
.home-page .nav .search { background: var(--cream); border-color: transparent; color: var(--ink); }
.home-page .nav .search kbd { background: #fff; }
html.dark .home-page .nav .search { background: var(--bg-soft); border-color: var(--line-strong); color: var(--text-3); }
html.dark .home-page .nav .search kbd { background: var(--bg); }
.home-page .nav .theme { background: var(--cream); border-color: transparent; }
html.dark .home-page .nav .theme { background: var(--bg-soft); border-color: var(--line-strong); }
@media (max-width: 959px) {
  html .home-page .nav .search, html.dark .home-page .nav .search { background: none; border-color: transparent; color: var(--text-2); width: 38px; padding: 0; justify-content: center; }
}
html.dark .nav .logo-light { display: none; }
html.dark .nav .logo-dark { display: block; }
</style>
