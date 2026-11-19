<script setup lang="ts">
import { ref, watch } from 'vue'
import type { Heading } from '../composables'

const props = defineProps<{ headings: Heading[]; active: string }>()
const el = ref<HTMLElement>()

// The outline scrolls on its own; keep the current section visible inside it.
watch(() => props.active, () => {
  const rail = el.value
  const link = rail?.querySelector<HTMLElement>('a.active')
  if (!rail || !link) return
  const top = link.offsetTop
  if (top < rail.scrollTop + 40 || top > rail.scrollTop + rail.clientHeight - 60) {
    rail.scrollTop = Math.max(0, top - rail.clientHeight / 2)
  }
})
</script>

<template>
  <nav v-if="headings.length" ref="el" class="outline" aria-label="On this page">
    <p class="title">On this page</p>
    <ul>
      <li v-for="h in headings" :key="h.id" :class="{ sub: h.level === 3 }">
        <a :href="`#${h.id}`" :class="{ active: h.id === active }" :aria-current="h.id === active ? 'location' : undefined">{{ h.text }}</a>
      </li>
    </ul>
  </nav>
</template>

<style scoped>
.outline { position: sticky; top: calc(var(--nav-h) + 28px); max-height: calc(100vh - var(--nav-h) - 56px); overflow-y: auto; padding-bottom: 24px; }
.title { margin: 0 0 8px 12px; font-size: 0.8125rem; font-weight: 650; }
ul { list-style: none; margin: 0; padding: 0; border-left: 1px solid var(--line); }
a {
  display: block; padding: 4px 12px; margin-left: -1px; border-left: 1px solid transparent;
  font-size: 0.8125rem; line-height: 1.45; color: var(--text-3); text-decoration: none; overflow-wrap: anywhere;
  transition: color 0.15s, border-color 0.15s;
}
.sub a { padding-left: 26px; }
a:hover { color: var(--text); }
a.active { color: var(--brand-text); border-left-color: var(--brand); font-weight: 550; }
</style>
