// The published releases of GramVault, read from GitHub when the site is built
// (VitePress data loader): visitors of the Download page make no request to
// GitHub until they click a file. Drafts and pre-releases are left out.
// The Site workflow builds again when a release is published. The list can lag
// behind that event by some seconds, so the build waits for the new release.

const repository = 'Mik1810/GramVault'

export type Package = 'msi' | 'deb' | 'appimage' | 'flatpak'

export type Asset = {
  name: string
  url: string
  size: number
}

export type Release = {
  version: string
  tag: string
  date: string
  url: string
  assets: Partial<Record<Package, Asset>>
}

declare const data: Release[]
export { data }

/** Which package a file of a release is, from the end of its name. */
const suffixes: [Package, RegExp][] = [
  ['msi', /-x64\.msi$/i],
  ['deb', /-amd64\.deb$/i],
  ['appimage', /-x86_64\.AppImage$/i],
  ['flatpak', /-x86_64\.flatpak$/i],
]

type GitHubAsset = { name: string; size: number; browser_download_url: string }
type GitHubRelease = {
  tag_name: string; published_at: string; html_url: string; draft: boolean; prerelease: boolean; assets: GitHubAsset[]
}

/** The releases GitHub lists, asked again while `expected` is not among them. */
async function listed(headers: Record<string, string>, expected: string | undefined): Promise<GitHubRelease[]> {
  for (let attempt = 1; ; attempt++) {
    const response = await fetch(`https://api.github.com/repos/${repository}/releases?per_page=100`, { headers })
    if (!response.ok) throw new Error(`GitHub releases: HTTP ${response.status}`)
    const releases = (await response.json()) as GitHubRelease[]
    if (!expected || releases.some((release) => release.tag_name === expected && !release.draft)) return releases
    // Failing keeps the site as it was rather than publishing an old list.
    if (attempt === 20) throw new Error(`GitHub releases: ${expected} is not listed`)
    await new Promise((resolve) => setTimeout(resolve, 15_000))
  }
}

export default {
  async load(): Promise<Release[]> {
    const headers: Record<string, string> = { Accept: 'application/vnd.github+json', 'User-Agent': 'gramvault-site' }
    // On CI the workflow token avoids the limit for anonymous requests.
    if (process.env.GITHUB_TOKEN) headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`
    // Set by the Site workflow when a release started it.
    const releases = await listed(headers, process.env.EXPECTED_TAG || undefined)
    const published = releases
      .filter((release) => !release.draft && !release.prerelease && /^v\d+\.\d+\.\d+$/.test(release.tag_name))
      .map((release): Release => {
        const assets: Release['assets'] = {}
        for (const asset of release.assets) {
          const kind = suffixes.find(([, pattern]) => pattern.test(asset.name))?.[0]
          if (!kind) continue
          assets[kind] = { name: asset.name, url: asset.browser_download_url, size: asset.size }
        }
        return {
          version: release.tag_name.slice(1),
          tag: release.tag_name,
          date: release.published_at.slice(0, 10),
          url: release.html_url,
          assets,
        }
      })
    // Newest first, by version number rather than by date.
    const parts = (version: string) => version.split('.').map(Number)
    published.sort((a, b) => {
      const [x, y] = [parts(a.version), parts(b.version)]
      return y[0] - x[0] || y[1] - x[1] || y[2] - x[2]
    })
    if (!published.length) throw new Error('GitHub releases: no published release')
    return published
  },
}
