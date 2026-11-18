import DefaultTheme from 'vitepress/theme'
import type { Theme } from 'vitepress'
import ConfigGenerator from './components/ConfigGenerator.vue'
import './custom.css'

export default {
  extends: DefaultTheme,
  enhanceApp({ app }) {
    app.component('ConfigGenerator', ConfigGenerator)
  },
} satisfies Theme
