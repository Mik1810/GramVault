<script setup lang="ts">
// A short silent loop in the guide, in place of a GIF: an MP4 is about ten
// times lighter. With reduced motion asked by the system it stays on its
// still, with the controls to play it.
import { onMounted, ref } from 'vue'
import { withBase } from 'vitepress'

const props = defineProps<{ src: string; poster: string; label: string }>()
const video = ref<HTMLVideoElement | null>(null)
const still = ref(false)

onMounted(() => {
  if (!window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
    video.value?.play().catch(() => { still.value = true })
    return
  }
  still.value = true
})
</script>

<template>
  <figure class="guide-video">
    <video ref="video" :src="withBase(props.src)" :poster="withBase(props.poster)" :aria-label="props.label"
      muted loop playsinline preload="metadata" :controls="still" />
    <figcaption>{{ props.label }}</figcaption>
  </figure>
</template>

<style scoped>
.guide-video { margin: 20px 0; }
.guide-video video {
  display: block; width: 100%; height: auto; aspect-ratio: 1100 / 680;
  border-radius: 10px; border: 1px solid var(--vp-c-divider); box-shadow: 0 12px 32px rgba(0, 0, 0, 0.18);
}
.guide-video figcaption { margin-top: 8px; text-align: center; font-size: 13px; color: var(--vp-c-text-2); }
</style>
