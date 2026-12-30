<script setup lang="ts">
// Microsoft's own badge, unaltered (apps.microsoft.com/badge): the dark one on
// the light theme and the other way round. Served from this site, so that
// opening a page asks nothing of Microsoft.
import { withBase } from 'vitepress'
</script>

<template>
  <a class="store-badge" href="https://apps.microsoft.com/detail/9N2B5MHZ2V0S" target="_blank" rel="noopener">
    <img class="on-light" :src="withBase('/images/store-badge-dark.svg')" alt="Download from the Microsoft Store" width="161" height="44">
    <img class="on-dark" :src="withBase('/images/store-badge-light.svg')" alt="Download from the Microsoft Store" width="161" height="44">
  </a>
</template>

<style scoped>
.store-badge { display: inline-block; line-height: 0; border-radius: 5px; }
.store-badge:focus-visible { outline: 2px solid var(--vp-c-brand-1); outline-offset: 3px; }
.store-badge img { width: 183px; height: auto; }
.on-dark, .dark .on-light { display: none; }
.dark .on-dark { display: block; }
</style>
