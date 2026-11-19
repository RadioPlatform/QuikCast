<script setup lang="ts">
import { withBase } from 'vitepress'
</script>

<template>
  <div class="missing">
    <h1>Page not found</h1>
    <p>That address is not in the documentation. It may have moved, or the link may have a typo.</p>
    <p class="row">
      <a :href="withBase('/')">Back to the start</a>
      <a :href="withBase('/guide/quickstart')">Quickstart</a>
      <a :href="withBase('/reference/configuration')">Configuration reference</a>
    </p>
  </div>
</template>

<style scoped>
.missing { max-width: 560px; margin: 0 auto; padding: 96px 24px; }
h1 { margin: 0 0 12px; font-size: 2rem; font-weight: 650; letter-spacing: -0.025em; }
p { margin: 0 0 20px; color: var(--text-2); }
.row { display: flex; flex-wrap: wrap; gap: 8px 20px; }
a { color: var(--brand-text); font-weight: 500; text-underline-offset: 3px; }
</style>
