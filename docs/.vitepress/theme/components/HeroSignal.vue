<script setup lang="ts">
import { onMounted, ref } from 'vue'

// Packets only travel when the reader has not asked for reduced motion. Set after mount so
// the server-rendered markup is the still diagram.
const motion = ref(false)
const scroller = ref<HTMLElement>()
onMounted(() => {
  // On a narrow screen the diagram scrolls sideways; start on Quikcast, not on the left edge.
  const el = scroller.value
  if (el) el.scrollLeft = (el.scrollWidth - el.clientWidth) / 2
  motion.value = !matchMedia('(prefers-reduced-motion: reduce)').matches
})

const rest = [8, 14, 22, 12, 24, 18, 10, 22, 16, 24, 12, 20, 9, 16]

type Flow = { id: string; d: string; dur: string; begin: string }
const flows: Flow[] = [
  { id: 'in-encoder', d: 'M210 124 H380', dur: '2.2s', begin: '0s' },
  { id: 'in-relay', d: 'M210 224 H380', dur: '2.6s', begin: '0.7s' },
  { id: 'out-web', d: 'M740 124 C825 124 825 66 910 66', dur: '2.2s', begin: '0.4s' },
  { id: 'out-phone', d: 'M740 124 C825 124 825 140 910 140', dur: '2.2s', begin: '1.1s' },
  { id: 'out-players', d: 'M740 124 C825 124 825 214 910 214', dur: '2.2s', begin: '1.7s' },
  { id: 'out-replica', d: 'M740 224 C825 224 825 288 910 288', dur: '2.6s', begin: '1.2s' },
]

const mounts = [
  { y: 84, path: '/radio.mp3', tag: 'MP3 · live', live: true, bars: 14 },
  { y: 184, path: '/partner', tag: 'AAC · relay', live: true, bars: 12 },
  { y: 284, path: '/backup-feed', tag: 'standby', live: false, bars: 0 },
]
const sources = [
  { y: 84, title: 'Encoder', sub: 'BUTT, Liquidsoap, FFmpeg', idle: false },
  { y: 184, title: 'Another station', sub: 'Icecast, SHOUTcast, HLS', idle: false },
  { y: 284, title: 'Backup feed', sub: 'Takes over if a source drops', idle: true },
]
const outputs = [
  { y: 34, title: 'Web player', sub: 'Browser, any device', tag: 'HLS' },
  { y: 108, title: 'Phone app', sub: 'iOS and Android', tag: 'HLS' },
  { y: 182, title: 'Radio players', sub: 'VLC and apps', tag: 'ICY titles' },
  { y: 256, title: 'Replica server', sub: 'Another Quikcast', tag: 'fan-out' },
]
</script>

<template>
  <figure class="signal">
    <div ref="scroller" class="scroll" tabindex="0" role="group" aria-label="Diagram, scrolls sideways on small screens">
      <svg
        viewBox="0 0 1120 420"
        role="img"
        aria-labelledby="signal-title signal-desc"
        xmlns="http://www.w3.org/2000/svg"
      >
        <title id="signal-title">How audio moves through Quikcast</title>
        <desc id="signal-desc">
          An encoder sends audio to the radio mount with a PUT or SOURCE request. A relay pulls another station onto the partner mount.
          A backup feed waits on a standby mount and takes over if a source drops. Mounts are served to web players and phone apps over HLS,
          to VLC and radio apps as MP3, AAC, Ogg or FLAC with ICY titles, and to a replica server. The operator console shows status,
          listeners and metrics.
        </desc>

        <!-- Connections -->
        <g class="wire" fill="none">
          <path v-for="f in flows" :key="f.id" :d="f.d" />
          <path class="standby" d="M210 324 H380" />
          <path class="standby" d="M740 370 C825 370 825 372 910 372" />
        </g>

        <g class="label" text-anchor="middle">
          <text x="295" y="112">PUT / SOURCE</text>
          <text x="295" y="212">pull</text>
          <text x="295" y="312">failover</text>
        </g>

        <!-- Sources -->
        <g v-for="s in sources" :key="s.title" :class="['node', { idle: s.idle }]">
          <rect x="0" :y="s.y" width="210" height="80" rx="10" />
          <text x="24" :y="s.y + 38" class="title">{{ s.title }}</text>
          <text x="24" :y="s.y + 60" class="sub">{{ s.sub }}</text>
        </g>

        <!-- Quikcast -->
        <g class="core">
          <rect class="shell" x="380" y="30" width="360" height="364" rx="16" />
          <text x="404" y="57" class="brandmark">quikcast</text>
          <line class="rule" x1="380" x2="740" y1="70" y2="70" />

          <g v-for="(m, r) in mounts" :key="m.path" :class="['mount', { live: m.live }]">
            <rect x="398" :y="m.y" width="324" height="80" rx="8" />
            <circle class="dot" cx="420" :cy="m.y + 40" r="4" />
            <text x="436" :y="m.y + 46" class="path">{{ m.path }}</text>
            <text x="706" :y="m.y + 66" class="meta" text-anchor="end">{{ m.tag }}</text>
            <g v-if="m.live" class="wave" :transform="`translate(${m.bars === 14 ? 566 : 586} ${m.y + 40})`">
              <rect
                v-for="i in m.bars"
                :key="i"
                class="bar"
                :x="(i - 1) * 10"
                :y="-rest[i - 1] / 2"
                width="4"
                :height="rest[i - 1]"
                rx="2"
                :style="{ animationDelay: `${((i - 1) * 0.13 + r * 0.4) % 1.4}s` }"
              />
            </g>
          </g>

        </g>

        <!-- Listeners -->
        <g v-for="o in outputs" :key="o.title" class="node">
          <rect x="910" :y="o.y" width="210" height="64" rx="10" />
          <text x="930" :y="o.y + 28" class="title sm">{{ o.title }}</text>
          <text x="930" :y="o.y + 48" class="sub">{{ o.sub }}</text>
          <text x="1104" :y="o.y + 27" class="meta" text-anchor="end">{{ o.tag }}</text>
        </g>
        <g class="node">
          <rect x="910" y="340" width="210" height="64" rx="10" />
          <text x="930" y="368" class="title sm">Operator console</text>
          <text x="930" y="388" class="sub">Status, listeners</text>
        </g>

        <!-- Packets -->
        <g v-if="motion" class="packets">
          <circle v-for="f in flows" :key="f.id" r="3.5">
            <animateMotion :path="f.d" :dur="f.dur" :begin="f.begin" repeatCount="indefinite" calcMode="linear" />
          </circle>
        </g>
      </svg>
    </div>
  </figure>
</template>

<style scoped>
.signal { margin: 0; }
.scroll { overflow-x: auto; scrollbar-width: thin; }
svg { display: block; width: 100%; min-width: 760px; height: auto; font-family: var(--font-sans); }

.wire path { stroke: var(--line-strong); stroke-width: 1.5; }
.wire .standby { stroke-dasharray: 3 6; opacity: 0.8; }
.label text { font-family: var(--font-mono); font-size: 11px; fill: var(--text-3); }

.node rect { fill: var(--bg-elev); stroke: var(--line-strong); stroke-width: 1; }
.node.idle rect { stroke-dasharray: 4 5; fill: transparent; }
.node .title { font-size: 17px; font-weight: 600; letter-spacing: -0.01em; fill: var(--text); }
.node .title.sm { font-size: 15px; }
.node .sub { font-size: 13px; fill: var(--text-3); }
.node.idle .title { fill: var(--text-2); }

.core .shell { fill: var(--bg-elev); stroke: var(--brand); stroke-width: 1.5; }
.core .rule { stroke: var(--line); }
.brandmark { font-size: 17px; font-weight: 650; letter-spacing: -0.02em; fill: var(--text); }
.meta { font-family: var(--font-mono); font-size: 12px; fill: var(--text-3); }
.foot { font-size: 12.5px; fill: var(--text-3); }

.mount rect { fill: var(--bg-soft); stroke: var(--line); }
.mount .dot { fill: var(--text-3); opacity: 0.6; }
.mount.live .dot { fill: var(--brand); opacity: 1; }
.mount .path { font-family: var(--font-mono); font-size: 15px; fill: var(--text); }
.mount:not(.live) .path { fill: var(--text-2); }
.mount .now { font-size: 12.5px; fill: var(--text-2); }

.bar { fill: var(--brand-text); opacity: 0.95; transform-box: fill-box; transform-origin: center; }
.packets circle { fill: var(--brand); }

@media (prefers-reduced-motion: no-preference) {
  .bar { animation: level 1.4s ease-in-out infinite alternate; }
}
@keyframes level {
  from { transform: scaleY(0.45); }
  to { transform: scaleY(1.15); }
}
</style>
