<script setup lang="ts">
// Under the buttons of the home page: the Store badge, the systems GramVault runs on and the
// latest version, which links to the Download page.
import { withBase } from 'vitepress'
import { data as releases } from '../../../releases.data'
import { icons } from '../platformIcons'
import StoreBadge from './StoreBadge.vue'

const latest = releases[0]
</script>

<template>
  <div class="store"><StoreBadge /></div>
  <div class="platforms">
    <span class="platform"><svg viewBox="0 0 24 24" aria-hidden="true"><path :d="icons.windows" /></svg>Windows</span>
    <span class="platform"><svg viewBox="0 0 24 24" aria-hidden="true"><path :d="icons.linux" /></svg>Linux</span>
    <span class="platform soon"><svg viewBox="0 0 24 24" aria-hidden="true"><path :d="icons.apple" /></svg>macOS soon</span>
    <a class="latest" :href="withBase('/download')">Latest: v{{ latest.version }}</a>
  </div>
</template>

<style scoped>
.store { margin-top: 24px; }
@media (max-width: 959px) { .store { text-align: center; } }
.platforms { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 18px; margin-top: 24px; font-size: 14px; color: var(--vp-c-text-2); }
@media (max-width: 959px) { .platforms { justify-content: center; } }
.platform { display: inline-flex; align-items: center; gap: 6px; font-weight: 500; }
.platform svg { width: 16px; height: 16px; fill: currentColor; }
.platform.soon { color: var(--vp-c-text-3); }
.latest {
  padding: 2px 10px; border: 1px solid var(--vp-c-brand-soft); border-radius: 999px; background: var(--vp-c-brand-soft);
  color: var(--vp-c-brand-1); font-weight: 600; text-decoration: none;
}
.latest:hover { border-color: var(--vp-c-brand-1); }
</style>
