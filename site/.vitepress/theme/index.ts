import { h } from 'vue'
import DefaultTheme from 'vitepress/theme'
import type { Theme } from 'vitepress'
import DownloadPage from './components/DownloadPage.vue'
import GuideVideo from './components/GuideVideo.vue'
import HomePlatforms from './components/HomePlatforms.vue'
import './custom.css'

export default {
  extends: DefaultTheme,
  Layout: () => h(DefaultTheme.Layout, null, {
    'home-hero-actions-after': () => h(HomePlatforms),
  }),
  enhanceApp({ app }) {
    app.component('DownloadPage', DownloadPage)
    app.component('GuideVideo', GuideVideo)
  },
} satisfies Theme
