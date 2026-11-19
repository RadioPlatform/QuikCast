<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { useData, useRoute, withBase } from 'vitepress'
import { isExternal, useNavActive, useSidebar, type NavItem } from '../composables'

defineProps<{ open: boolean }>()

const { theme } = useData()
const route = useRoute()
const { groups, isActive } = useSidebar()
const navActive = useNavActive()
const links = computed(() => (theme.value.nav ?? []) as NavItem[])
const el = ref<HTMLElement>()

// Keep the current page visible inside the rail.
const reveal = async () => {
  await nextTick()
  const rail = el.value
  const current = rail?.querySelector<HTMLElement>('a.active')
  if (!rail || !current) return
  const top = current.offsetTop - rail.clientHeight / 2 + current.clientHeight / 2
  rail.scrollTop = Math.max(0, top)
}
onMounted(reveal)
watch(() => route.path, reveal)
</script>

<template>
  <aside ref="el" class="sidebar" :class="{ open, bare: !groups.length }" aria-label="Documentation">
    <nav>
      <ul class="site-links">
        <li v-for="item in links" :key="item.text">
          <a
            :href="isExternal(item.link) ? item.link : withBase(item.link ?? '/')"
            :class="{ active: navActive(item) }"
            :target="item.target"
            :rel="item.rel"
          >{{ item.text }}</a>
        </li>
      </ul>
      <section v-for="group in groups" :key="group.text" class="group">
        <p class="group-title">{{ group.text }}</p>
        <ul>
          <li v-for="item in group.items" :key="item.link">
            <a
              :href="withBase(item.link ?? '/')"
              :class="{ active: isActive(item.link) }"
              :aria-current="isActive(item.link) ? 'page' : undefined"
            >{{ item.text }}</a>
          </li>
        </ul>
      </section>
    </nav>
  </aside>
</template>

<style scoped>
.sidebar {
  position: sticky; top: var(--nav-h); align-self: start; height: calc(100vh - var(--nav-h)); overflow-y: auto;
  padding: 28px 16px 48px 24px; border-right: 1px solid var(--line); background: var(--bg);
  overscroll-behavior: contain;
}
ul { list-style: none; margin: 0; padding: 0; }
.group + .group { margin-top: 28px; }
.group-title { margin: 0 0 6px 10px; font-size: 0.8125rem; font-weight: 650; color: var(--text); letter-spacing: 0; }
a {
  display: block; padding: 5px 10px; border-radius: var(--radius-sm); font-size: 0.875rem; line-height: 1.5;
  color: var(--text-2); text-decoration: none; transition: color 0.15s, background-color 0.15s;
}
a:hover { color: var(--text); background: var(--bg-soft); }
a.active { color: var(--brand-text); background: var(--brand-soft); font-weight: 550; }
.site-links { display: none; margin-bottom: 24px; padding-bottom: 16px; border-bottom: 1px solid var(--line); }

@media (min-width: 960px) {
  .sidebar.bare { display: none; }
}
@media (max-width: 959px) {
  .sidebar {
    position: fixed; z-index: 50; top: var(--nav-h); left: 0; bottom: 0; width: min(320px, 86vw); height: auto; align-self: auto;
    border-right: 1px solid var(--line-strong); box-shadow: var(--popover-shadow);
    transform: translateX(-102%); visibility: hidden;
    transition: transform 0.28s var(--ease-out), visibility 0s linear 0.28s;
  }
  .sidebar.open { transform: none; visibility: visible; transition: transform 0.28s var(--ease-out); }
  .site-links { display: block; }
  a { padding: 8px 10px; font-size: 0.9375rem; }
}
</style>
