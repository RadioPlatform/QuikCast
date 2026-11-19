import { computed, onMounted, onUnmounted, ref } from 'vue'
import { onContentUpdated, useData, useRoute } from 'vitepress'

export type NavItem = {
  text: string
  link?: string
  items?: NavItem[]
  activeMatch?: string
  target?: string
  rel?: string
}

export const isExternal = (link?: string) => !!link && /^[a-z][a-z0-9+.-]*:/i.test(link)

/** "/guide/quickstart.html", "/guide/quickstart/" and "/guide/quickstart" all compare equal. */
export const normalize = (path: string) =>
  decodeURI(path)
    .replace(/[?#].*$/, '')
    .replace(/(^|\/)index(\.html)?$/, '$1')
    .replace(/\.(html|md)$/, '')
    .replace(/(.)\/$/, '$1') || '/'

export function useSidebar() {
  const { theme } = useData()
  const route = useRoute()

  const groups = computed<NavItem[]>(() => {
    const cfg = theme.value.sidebar as NavItem[] | Record<string, NavItem[]> | undefined
    if (!cfg) return []
    if (Array.isArray(cfg)) return cfg
    const path = normalize(route.path) + '/'
    const key = Object.keys(cfg)
      .filter((k) => path.startsWith(k.endsWith('/') ? k : `${k}/`))
      .sort((a, b) => b.length - a.length)[0]
    return key ? cfg[key] : []
  })

  const flat = computed(() => groups.value.flatMap((g) => g.items ?? (g.link ? [g] : [])).filter((i) => i.link))
  const index = computed(() => flat.value.findIndex((i) => normalize(i.link!) === normalize(route.path)))
  const prev = computed(() => (index.value > 0 ? flat.value[index.value - 1] : undefined))
  const next = computed(() => (index.value >= 0 ? flat.value[index.value + 1] : undefined))
  const isActive = (link?: string) => !!link && normalize(link) === normalize(route.path)

  return { groups, prev, next, isActive }
}

export function useNavActive() {
  const route = useRoute()
  return (item: NavItem) => {
    if (!item.link || isExternal(item.link)) return false
    if (item.activeMatch) return new RegExp(item.activeMatch).test(normalize(route.path))
    return normalize(route.path).startsWith(normalize(item.link))
  }
}

export type Heading = { id: string; text: string; level: number }

export function useOutline() {
  const headings = ref<Heading[]>([])
  const active = ref('')
  let frame = 0

  const textOf = (el: Element) => {
    const copy = el.cloneNode(true) as HTMLElement
    copy.querySelectorAll('.header-anchor').forEach((n) => n.remove())
    return copy.textContent?.trim() ?? ''
  }
  const spy = () => {
    cancelAnimationFrame(frame)
    frame = requestAnimationFrame(() => {
      const list = headings.value
      if (!list.length) return (active.value = '')
      const atBottom = window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 4
      let current = list[0].id
      for (const h of list) {
        const el = document.getElementById(h.id)
        if (el && el.getBoundingClientRect().top <= 96) current = h.id
        else if (el) break
      }
      active.value = atBottom ? list[list.length - 1].id : current
    })
  }

  onContentUpdated(() => {
    headings.value = [...document.querySelectorAll('.doc-content :is(h2, h3)[id]')].map((el) => ({
      id: el.id,
      level: Number(el.tagName[1]),
      text: textOf(el),
    }))
    spy()
  })
  onMounted(() => window.addEventListener('scroll', spy, { passive: true }))
  onUnmounted(() => {
    window.removeEventListener('scroll', spy)
    cancelAnimationFrame(frame)
  })

  return { headings, active }
}

/** Copy buttons and code-group tabs, which the default VitePress theme normally wires up. */
export function useDocBehaviors() {
  const onClick = (e: MouseEvent) => {
    const target = e.target as HTMLElement | null
    if (!target?.closest) return

    const copy = target.closest('div[class*="language-"] > button.copy') as HTMLButtonElement | null
    if (copy) {
      const pre = copy.parentElement?.querySelector('pre')
      if (!pre) return
      const clone = pre.cloneNode(true) as HTMLElement
      clone.querySelectorAll('.diff.remove, .vp-copy-ignore').forEach((n) => n.remove())
      const text = (clone.textContent ?? '').replace(/\n+$/, '')
      navigator.clipboard?.writeText(text).then(() => {
        copy.classList.add('copied')
        copy.setAttribute('title', 'Copied')
        setTimeout(() => {
          copy.classList.remove('copied')
          copy.setAttribute('title', 'Copy Code')
        }, 1800)
      })
      return
    }

    const tab = target.closest('.vp-code-group input') as HTMLInputElement | null
    if (tab) {
      const group = tab.closest('.vp-code-group')
      if (!group) return
      const i = [...group.querySelectorAll('.tabs input')].indexOf(tab)
      const blocks = group.querySelectorAll('.blocks > div')
      blocks.forEach((b, n) => b.classList.toggle('active', n === i))
    }
  }
  onMounted(() => document.addEventListener('click', onClick))
  onUnmounted(() => document.removeEventListener('click', onClick))
}

export type ThemePref = 'light' | 'system' | 'dark'
const KEY = 'quikcast-theme'
const pref = ref<ThemePref>('system')

/** Light / System / Dark. "system" follows the OS setting live. The inline head script applies it before first paint. */
export function useTheme() {
  let media: MediaQueryList | undefined

  const apply = () => {
    const dark = pref.value === 'dark' || (pref.value === 'system' && !!media?.matches)
    const root = document.documentElement
    root.classList.toggle('dark', dark)
    root.dataset.theme = pref.value
  }
  const set = (next: ThemePref) => {
    pref.value = next
    try {
      next === 'system' ? localStorage.removeItem(KEY) : localStorage.setItem(KEY, next)
    } catch {
      /* storage blocked: the choice lasts for this page view */
    }
    apply()
  }
  const onSystemChange = () => pref.value === 'system' && apply()

  onMounted(() => {
    media = matchMedia('(prefers-color-scheme: dark)')
    try {
      const saved = localStorage.getItem(KEY)
      pref.value = saved === 'light' || saved === 'dark' ? saved : 'system'
    } catch {
      pref.value = 'system'
    }
    media.addEventListener('change', onSystemChange)
    apply()
  })
  onUnmounted(() => media?.removeEventListener('change', onSystemChange))

  return { pref, set }
}
