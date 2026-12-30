<script setup lang="ts">
// The Download page: one card per system, a version picker (the latest by
// default, ?version=x.y.z for another) and, for each package, the file on
// GitHub with its size.
import { computed, onMounted, ref, watch } from 'vue'
import { withBase } from 'vitepress'
import { data as releases, type Asset, type Package } from '../../../releases.data'
import { icons, type IconName } from '../platformIcons'
import StoreBadge from './StoreBadge.vue'

const latest = releases[0]
const version = ref(latest.version)
const release = computed(() => releases.find((item) => item.version === version.value) ?? latest)

onMounted(() => {
  const asked = new URLSearchParams(location.search).get('version')
  if (asked && releases.some((item) => item.version === asked)) version.value = asked
})
watch(version, (value) => {
  const url = new URL(location.href)
  if (value === latest.version) url.searchParams.delete('version')
  else url.searchParams.set('version', value)
  history.replaceState(history.state, '', url)
})

type LinuxPackage = Extract<Package, 'deb' | 'appimage' | 'flatpak'>
const linuxPackages: { id: LinuxPackage; label: string; icon: IconName }[] = [
  { id: 'deb', label: '.deb', icon: 'debian' },
  { id: 'appimage', label: 'AppImage', icon: 'appimage' },
  { id: 'flatpak', label: 'Flatpak', icon: 'flatpak' },
]
const linux = ref<LinuxPackage>('deb')

const msi = computed(() => release.value.assets.msi)
const linuxAsset = computed(() => release.value.assets[linux.value])

const date = computed(() => new Date(`${release.value.date}T00:00:00Z`)
  .toLocaleDateString('en-US', { year: 'numeric', month: 'long', day: 'numeric', timeZone: 'UTC' }))

function size(asset: Asset) {
  return `${(asset.size / 1_000_000).toFixed(1)} MB`
}

/** Moves between the Linux packages with the arrow keys, as in a tab list. */
function moveTab(event: KeyboardEvent, index: number) {
  const step = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0
  if (!step) return
  event.preventDefault()
  const next = (index + step + linuxPackages.length) % linuxPackages.length
  linux.value = linuxPackages[next].id
  ;(event.currentTarget as HTMLElement).parentElement?.querySelectorAll<HTMLElement>('[role="tab"]')[next]?.focus()
}
</script>

<template>
  <div class="dl">
    <header class="dl-head">
      <h1>Download GramVault</h1>
      <p class="dl-lead">Free and open source. Your files stay in your own Telegram account.</p>
      <div class="dl-version">
        <label for="dl-version">Version</label>
        <select id="dl-version" v-model="version">
          <option v-for="item in releases" :key="item.version" :value="item.version">
            {{ item === latest ? `Latest (${item.version})` : item.version }}
          </option>
        </select>
        <span class="dl-date">Released {{ date }}</span>
        <a class="dl-notes" :href="release.url" target="_blank" rel="noopener">Release notes</a>
      </div>
    </header>

    <div class="dl-grid">
      <section class="dl-card" aria-labelledby="dl-windows">
        <svg class="dl-logo windows" viewBox="0 0 24 24" aria-hidden="true"><path :d="icons.windows" /></svg>
        <h2 id="dl-windows">Windows</h2>
        <p class="dl-system">Windows 10 and 11, 64-bit</p>
        <template v-if="msi">
          <div class="dl-file"><span class="dl-name">{{ msi.name }}</span><span class="dl-size">{{ size(msi) }}</span></div>
          <a class="dl-button" :href="msi.url">Download installer</a>
          <a class="dl-more" :href="withBase('/guide/getting-started#install-on-windows')">How to install</a>
        </template>
        <p v-else class="dl-missing">No installer for this version.</p>
      </section>

      <section class="dl-card" aria-labelledby="dl-linux">
        <svg class="dl-logo" viewBox="0 0 24 24" aria-hidden="true"><path :d="icons.linux" /></svg>
        <h2 id="dl-linux">Linux</h2>
        <p class="dl-system">64-bit (x86_64)</p>
        <div class="dl-tabs" role="tablist" aria-label="Linux package">
          <button v-for="(item, index) in linuxPackages" :key="item.id" type="button" role="tab"
            :aria-selected="linux === item.id" :tabindex="linux === item.id ? 0 : -1"
            @click="linux = item.id" @keydown="moveTab($event, index)">
            <svg viewBox="0 0 24 24" aria-hidden="true"><path :d="icons[item.icon]" /></svg>{{ item.label }}
          </button>
        </div>
        <div role="tabpanel" class="dl-panel">
          <template v-if="linuxAsset">
            <div class="dl-file"><span class="dl-name">{{ linuxAsset.name }}</span><span class="dl-size">{{ size(linuxAsset) }}</span></div>
            <a class="dl-button" :href="linuxAsset.url">Download {{ linuxPackages.find((item) => item.id === linux)?.label }}</a>
            <a class="dl-more" :href="withBase('/guide/getting-started#install-on-linux')">How to install</a>
          </template>
          <p v-else class="dl-missing">This package is not available for this version.</p>
        </div>
      </section>

      <section class="dl-card soon" aria-labelledby="dl-macos">
        <svg class="dl-logo" viewBox="0 0 24 24" aria-hidden="true"><path :d="icons.apple" /></svg>
        <h2 id="dl-macos">macOS</h2>
        <span class="dl-soon">Coming soon</span>
        <p class="dl-system">A version for macOS is planned. Meanwhile, follow the project on GitHub.</p>
        <a class="dl-more" href="https://github.com/Mik1810/GramVault" target="_blank" rel="noopener">GramVault on GitHub</a>
      </section>
    </div>

    <aside class="dl-store">
      <StoreBadge />
      <p><strong>On Windows, also in the Microsoft Store.</strong> It updates itself, with no SmartScreen warning. It gets the releases that add features.</p>
    </aside>

    <p class="dl-foot">
      Every file is built by GitHub Actions from the public source code, with a record of where it came from:
      <a :href="withBase('/guide/getting-started#verify-the-installer')">verify it</a> before installing.
      All files of this version are on its <a :href="release.url" target="_blank" rel="noopener">release page</a>.
    </p>
  </div>
</template>

<style scoped>
.dl { max-width: 1152px; margin: 0 auto; padding: 48px 24px 96px; }
.dl-head { text-align: center; margin-bottom: 40px; }
.dl-head h1 {
  font-size: 40px; line-height: 1.2; font-weight: 700; letter-spacing: -0.02em;
  background: var(--vp-home-hero-name-background); -webkit-background-clip: text; background-clip: text; color: transparent;
}
.dl-lead { margin-top: 12px; font-size: 18px; color: var(--vp-c-text-2); }
.dl-version { display: inline-flex; flex-wrap: wrap; align-items: center; justify-content: center; gap: 10px 14px; margin-top: 24px; font-size: 14px; color: var(--vp-c-text-2); }
.dl-version label { font-weight: 600; color: var(--vp-c-text-1); }
.dl-version select {
  padding: 6px 30px 6px 12px; border: 1px solid var(--vp-c-divider); border-radius: 8px; background: var(--vp-c-bg-soft); color: var(--vp-c-text-1);
  font: inherit; font-weight: 600; cursor: pointer; appearance: none;
  background-image: linear-gradient(45deg, transparent 50%, currentColor 50%), linear-gradient(135deg, currentColor 50%, transparent 50%);
  background-position: calc(100% - 15px) 50%, calc(100% - 10px) 50%; background-size: 5px 5px; background-repeat: no-repeat;
}
.dl-version select:focus-visible { outline: 2px solid var(--vp-c-brand-1); outline-offset: 2px; }
.dl-notes { color: var(--vp-c-brand-1); font-weight: 500; }

.dl-grid { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 20px; align-items: stretch; }
@media (max-width: 960px) { .dl-grid { grid-template-columns: minmax(0, 1fr); max-width: 560px; margin: 0 auto; } }
.dl-card {
  display: flex; flex-direction: column; align-items: flex-start; gap: 12px; min-width: 0; padding: 28px;
  border: 1px solid var(--vp-c-divider); border-radius: 14px; background: var(--vp-c-bg-soft);
  transition: border-color .2s, box-shadow .2s;
}
.dl-card:not(.soon):hover { border-color: var(--vp-c-brand-2); box-shadow: 0 12px 32px rgba(0, 0, 0, .12); }
.dl-card h2 { margin: 0; padding: 0; border: 0; font-size: 22px; font-weight: 700; }
.dl-logo { width: 44px; height: 44px; fill: var(--vp-c-text-1); }
.dl-logo.windows { fill: var(--vp-c-brand-1); }
.dl-system { margin: -6px 0 4px; font-size: 14px; color: var(--vp-c-text-2); }

.dl-tabs { display: flex; gap: 4px; width: 100%; padding: 4px; border-radius: 10px; background: var(--vp-c-default-soft); }
.dl-tabs button {
  display: inline-flex; flex: 1; align-items: center; justify-content: center; gap: 6px; padding: 6px 8px; border-radius: 7px;
  font-size: 14px; font-weight: 500; color: var(--vp-c-text-2); white-space: nowrap;
}
.dl-tabs button svg { width: 15px; height: 15px; fill: currentColor; }
.dl-tabs button[aria-selected='true'] { background: var(--vp-c-bg); color: var(--vp-c-text-1); box-shadow: 0 1px 3px rgba(0, 0, 0, .16); }
.dl-tabs button:focus-visible { outline: 2px solid var(--vp-c-brand-1); outline-offset: 1px; }
.dl-panel { display: flex; flex-direction: column; align-items: flex-start; gap: 12px; width: 100%; }

.dl-file { display: flex; justify-content: space-between; gap: 12px; width: 100%; font-size: 13px; }
.dl-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--vp-font-family-mono); color: var(--vp-c-text-1); }
.dl-size { flex: none; color: var(--vp-c-text-2); }
.dl-button {
  display: inline-flex; justify-content: center; width: 100%; padding: 10px 20px; border-radius: 20px;
  background: var(--vp-button-brand-bg); color: var(--vp-button-brand-text); font-size: 15px; font-weight: 600; text-decoration: none;
  transition: background-color .2s;
}
.dl-button:hover { background: var(--vp-button-brand-hover-bg); color: var(--vp-button-brand-hover-text); }
.dl-more { margin-top: auto; padding-top: 4px; font-size: 14px; font-weight: 500; color: var(--vp-c-brand-1); }
.dl-missing { font-size: 14px; color: var(--vp-c-text-2); }

.dl-card.soon { opacity: .8; }
.dl-card.soon .dl-logo { fill: var(--vp-c-text-3); }
.dl-soon {
  padding: 2px 10px; border-radius: 999px; background: var(--vp-c-default-soft);
  font-size: 12px; font-weight: 600; letter-spacing: .04em; text-transform: uppercase; color: var(--vp-c-text-2);
}

.dl-store {
  display: flex; align-items: center; gap: 16px 24px; margin-top: 20px; padding: 20px 28px;
  border: 1px solid var(--vp-c-divider); border-radius: 14px; background: var(--vp-c-bg-soft);
}
.dl-store p { margin: 0; font-size: 14px; line-height: 1.6; color: var(--vp-c-text-2); }
.dl-store strong { display: block; font-weight: 600; color: var(--vp-c-text-1); }
@media (max-width: 960px) { .dl-store { max-width: 560px; margin-inline: auto; } }
@media (max-width: 560px) { .dl-store { flex-direction: column; align-items: flex-start; } }

.dl-foot { max-width: 720px; margin: 40px auto 0; text-align: center; font-size: 14px; color: var(--vp-c-text-2); }
.dl-foot a { color: var(--vp-c-brand-1); font-weight: 500; }
</style>
