import { readFileSync } from 'node:fs'
import { defineConfig } from 'vitepress'

// The version in the navigation bar follows the desktop app.
const version: string = JSON.parse(readFileSync(new URL('../../apps/desktop/package.json', import.meta.url), 'utf8')).version
const repo = 'https://github.com/Mik1810/GramVault'
// GitHub Pages serves the project at the repository name, case-sensitive.
const base = '/GramVault/'

export default defineConfig({
  lang: 'en-US',
  title: 'GramVault',
  description: 'A file explorer for your files on Telegram.',
  base,
  cleanUrls: true,
  // Page dates come from git history: on CI only (git is not on the Windows host).
  lastUpdated: !!process.env.CI,
  head: [
    ['link', { rel: 'icon', type: 'image/png', href: `${base}favicon.png` }],
    ['meta', { name: 'theme-color', content: '#4cc2ff' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:title', content: 'GramVault' }],
    ['meta', { property: 'og:description', content: 'A file explorer for your files on Telegram.' }],
    ['meta', { property: 'og:image', content: `https://mik1810.github.io${base}logo.png` }],
  ],
  themeConfig: {
    logo: '/favicon.png',
    nav: [
      { text: 'Download', link: '/download' },
      { text: 'Guide', link: '/guide/', activeMatch: '/guide/' },
      { text: 'Privacy', link: '/privacy' },
      {
        text: `v${version}`,
        items: [
          { text: 'Releases', link: `${repo}/releases` },
          { text: 'Changelog', link: `${repo}/blob/main/CHANGELOG.md` },
        ],
      },
    ],
    sidebar: {
      '/guide/': [
        {
          text: 'Introduction',
          items: [
            { text: 'What is GramVault?', link: '/guide/' },
            { text: 'What’s new in 1.11', link: '/guide/whats-new' },
            { text: 'Getting started', link: '/guide/getting-started' },
          ],
        },
        {
          text: 'Everyday use',
          items: [
            { text: 'Files and folders', link: '/guide/files' },
            { text: 'Uploading', link: '/guide/uploading' },
            { text: 'Sync a folder', link: '/guide/sync' },
            { text: 'Downloading, opening and watching', link: '/guide/downloading' },
            { text: 'Trash', link: '/guide/trash' },
            { text: 'Transfers', link: '/guide/transfers' },
            { text: 'Archives in File Explorer', link: '/guide/file-explorer' },
            { text: 'Command line', link: '/guide/command-line' },
            { text: 'Settings', link: '/guide/settings' },
          ],
        },
        {
          text: 'Your data',
          items: [
            { text: 'Storage used', link: '/guide/storage' },
            { text: 'Encrypted archives', link: '/guide/encryption' },
            { text: 'Backup and export', link: '/guide/backup' },
            { text: 'New PC and recovery', link: '/guide/recovery' },
            { text: 'Privacy', link: '/privacy' },
          ],
        },
        {
          text: 'Help',
          items: [
            { text: 'Common problems', link: '/guide/troubleshooting' },
          ],
        },
      ],
    },
    socialLinks: [{ icon: 'github', link: repo }],
    search: { provider: 'local' },
    editLink: {
      pattern: `${repo}/edit/main/site/:path`,
      text: 'Suggest changes to this page',
    },
    outline: { level: [2, 3] },
    footer: {
      message: 'Released under the AGPL-3.0-or-later license. GramVault uses the Telegram API and is not affiliated with Telegram.',
    },
  },
})
