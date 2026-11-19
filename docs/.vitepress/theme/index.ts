import type { Theme } from 'vitepress'
import '@fontsource-variable/geist'
import '@fontsource-variable/geist-mono'
// Icon masks used by the (reused) local-search dialog. Nothing else from the default theme is loaded.
import 'vitepress/dist/client/theme-default/styles/icons.css'
import './styles/tokens.css'
import './styles/doc.css'
import './styles/search.css'
import Layout from './Layout.vue'
import ConfigGenerator from './components/ConfigGenerator.vue'

export default {
  Layout,
  enhanceApp({ app }) {
    app.component('ConfigGenerator', ConfigGenerator)
  },
} satisfies Theme
