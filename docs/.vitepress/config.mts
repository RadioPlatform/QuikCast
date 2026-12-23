import { defineConfig } from 'vitepress'
import { withMermaid } from 'vitepress-plugin-mermaid'

// The site is served from the root (Cloudflare Workers). Set DOCS_BASE=/sub/ to host it under a sub-path.
const base = process.env.DOCS_BASE ?? '/'

export default withMermaid(defineConfig({
  // Diagrams use neutral greys in light mode; the plugin switches to its dark theme by itself.
  mermaid: {
    theme: 'neutral',
    themeVariables: { fontFamily: "'Geist Variable', ui-sans-serif, system-ui, sans-serif", fontSize: '15px' },
  },
  title: 'Quikcast',
  description: 'A small, fast audio streaming server for internet radio and live broadcasts.',
  base,
  cleanUrls: true,
  lastUpdated: true,
  scrollOffset: 88,
  sitemap: { hostname: 'https://quikcastdocs.streamafrica.net/' },
  // public/ is copied verbatim; keep raw Markdown there (ai.md) out of page rendering.
  srcExclude: ['internal/**', 'node_modules/**', 'public/**', 'README.md'],
  vite: {
    // Pre-bundle Mermaid's CommonJS dependencies so the dev server can load them.
    optimizeDeps: { include: ['mermaid'] },
  },
  // Light / System / Dark is handled by the theme (composables.ts), not by VitePress's two-state toggle.
  appearance: false,
  head: [
    ['script', {}, `(()=>{try{var p=localStorage.getItem('quikcast-theme')||'system';var d=p==='dark'||(p==='system'&&matchMedia('(prefers-color-scheme: dark)').matches);var h=document.documentElement;h.classList.toggle('dark',d);h.dataset.theme=p}catch(e){}})()`],
    ['link', { rel: 'icon', type: 'image/svg+xml', href: `${base}logo.svg` }],
    ['meta', { name: 'theme-color', content: '#2563eb' }],
  ],
  themeConfig: {
    logo: { light: '/logo-light.svg', dark: '/logo-dark.svg', alt: 'quikCast' },
    siteTitle: false,
    nav: [
      { text: 'Guide', link: '/guide/introduction', activeMatch: '/guide/' },
      { text: 'Reference', link: '/reference/configuration', activeMatch: '/reference/' },
      { text: 'Clients', link: '/clients/', activeMatch: '/clients/' },
      { text: 'Changelog', link: '/changelog', activeMatch: '/changelog' },
      { text: 'ai.md', link: 'https://quikcastdocs.streamafrica.net/ai.md', target: '_blank', rel: 'noopener' },
    ],
    sidebar: {
      '/guide/': [
        {
          text: 'Getting started',
          items: [
            { text: 'What is Quikcast?', link: '/guide/introduction' },
            { text: 'Install', link: '/guide/installation' },
            { text: 'Quickstart (try it by hand)', link: '/guide/quickstart' },
            { text: 'Connect an encoder', link: '/guide/connect-encoder' },
          ],
        },
        {
          text: 'Streaming',
          items: [
            { text: 'Streams and mounts', link: '/guide/mounts' },
            { text: 'Backup streams (fallback)', link: '/guide/fallback' },
            { text: 'Keep listeners connected (silence)', link: '/guide/silence' },
            { text: 'Relay another station', link: '/guide/relays' },
            { text: 'Primary and replica', link: '/guide/replicas' },
            { text: 'HLS for browsers and apps', link: '/guide/hls' },
            { text: 'MPEG-DASH for audio', link: '/guide/dash' },
            { text: 'Icecast-compatible API', link: '/guide/icecast-api' },
          ],
        },
        {
          text: 'Security',
          items: [
            { text: 'Limit who can listen', link: '/guide/access-control' },
            { text: 'Write security rules', link: '/guide/rules' },
            { text: 'Signed, expiring links', link: '/guide/signed-urls' },
            { text: 'Ask your application', link: '/guide/url-auth' },
            { text: 'HTTPS and proxies', link: '/guide/https-and-proxies' },
          ],
        },
        {
          text: 'Running it',
          items: [
            { text: 'Operator console', link: '/guide/operator-console' },
            { text: 'Monitoring', link: '/guide/monitoring' },
            { text: 'Production checklist', link: '/guide/production' },
            { text: 'Troubleshooting', link: '/guide/troubleshooting' },
          ],
        },
      ],
      '/clients/': [
        {
          text: 'Client libraries',
          items: [
            { text: 'Overview', link: '/clients/' },
            { text: 'PHP', link: '/clients/php' },
          ],
        },
      ],
      '/reference/': [
        {
          text: 'Reference',
          items: [
            { text: 'Configuration', link: '/reference/configuration' },
            { text: 'Config generator', link: '/reference/config-generator' },
            { text: 'Command line and signals', link: '/reference/cli' },
            { text: 'Rules language', link: '/reference/rules' },
            { text: 'Management API', link: '/reference/management-api' },
            { text: 'HLS ingest API', link: '/reference/hls-ingest-api' },
            { text: 'Metrics', link: '/reference/metrics' },
            { text: 'Capacity and limits', link: '/reference/limits' },
            { text: 'Glossary', link: '/reference/glossary' },
          ],
        },
      ],
    },
    search: { provider: 'local' },
    outline: { level: [2, 3], label: 'On this page' },
    footer: {
      message: 'Quikcast, A RadioPlatform Project.',
    },
  },
}))
