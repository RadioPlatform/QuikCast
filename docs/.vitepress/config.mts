import { defineConfig } from 'vitepress'
import { withMermaid } from 'vitepress-plugin-mermaid'

// GitHub Pages serves the site under /QuikCast/. Override with DOCS_BASE=/ for a custom domain.
const base = process.env.DOCS_BASE ?? '/QuikCast/'

export default withMermaid(defineConfig({
  title: 'Quikcast',
  description: 'A small, fast audio streaming server for internet radio and live broadcasts.',
  base,
  cleanUrls: true,
  lastUpdated: true,
  srcExclude: ['internal/**', 'node_modules/**'],
  vite: {
    // Pre-bundle Mermaid's CommonJS dependencies so the dev server can load them.
    optimizeDeps: { include: ['mermaid'] },
  },
  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: `${base}logo.svg` }],
    ['meta', { name: 'theme-color', content: '#0d9488' }],
  ],
  themeConfig: {
    logo: '/logo.svg',
    siteTitle: 'Quikcast',
    nav: [
      { text: 'Guide', link: '/guide/introduction', activeMatch: '/guide/' },
      { text: 'Reference', link: '/reference/configuration', activeMatch: '/reference/' },
      { text: 'Contributing', link: '/contributing/architecture', activeMatch: '/contributing/' },
      { text: 'Releases', link: 'https://github.com/RadioPlatform/QuikCast/releases' },
    ],
    sidebar: {
      '/guide/': [
        {
          text: 'Getting started',
          items: [
            { text: 'What is Quikcast?', link: '/guide/introduction' },
            { text: 'Install', link: '/guide/installation' },
            { text: 'Quickstart', link: '/guide/quickstart' },
            { text: 'Connect an encoder', link: '/guide/connect-encoder' },
          ],
        },
        {
          text: 'Streaming',
          items: [
            { text: 'Streams and mounts', link: '/guide/mounts' },
            { text: 'Backup streams (fallback)', link: '/guide/fallback' },
            { text: 'Relay another station', link: '/guide/relays' },
            { text: 'HLS for browsers and apps', link: '/guide/hls' },
          ],
        },
        {
          text: 'Security',
          items: [
            { text: 'Limit who can listen', link: '/guide/access-control' },
            { text: 'Signed, expiring links', link: '/guide/signed-urls' },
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
      '/reference/': [
        {
          text: 'Reference',
          items: [
            { text: 'Configuration', link: '/reference/configuration' },
            { text: 'Command line and signals', link: '/reference/cli' },
            { text: 'Management API', link: '/reference/management-api' },
            { text: 'HLS ingest API', link: '/reference/hls-ingest-api' },
            { text: 'Metrics', link: '/reference/metrics' },
            { text: 'Capacity and limits', link: '/reference/limits' },
            { text: 'Glossary', link: '/reference/glossary' },
          ],
        },
      ],
      '/contributing/': [
        {
          text: 'Contributing',
          items: [
            { text: 'Architecture', link: '/contributing/architecture' },
            { text: 'Development', link: '/contributing/development' },
            { text: 'Writing docs', link: '/contributing/documentation' },
          ],
        },
      ],
    },
    socialLinks: [{ icon: 'github', link: 'https://github.com/RadioPlatform/QuikCast' }],
    search: { provider: 'local' },
    outline: { level: [2, 3], label: 'On this page' },
    editLink: {
      pattern: 'https://github.com/RadioPlatform/QuikCast/edit/main/docs/:path',
      text: 'Edit this page on GitHub',
    },
    footer: {
      message: 'Documentation for Quikcast.',
      copyright: 'Examples use placeholder hostnames and credentials. Never reuse them.',
    },
  },
}))
