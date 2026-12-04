// New versions (#82, #83): at launch the window asks GitHub's public API for
// the published releases and, when one is newer than this app, shows a notice
// with a button to the Releases page. Nothing is downloaded or installed, and
// the only request is to api.github.com, without any data about the user or
// the archive. The check can be turned off in Settings; the choice, the last
// check and the notice dismissed stay in the window's local storage.
import { invoke } from '@tauri-apps/api/core';
import { Sparkles, X } from 'lucide-react';
import { useEffect, useSyncExternalStore } from 'react';
import { useI18n } from './i18n';

const API = 'https://api.github.com/repos/Mik1810/GramVault/releases?per_page=30';
const ENABLED = 'gramvault.updates';
const CHECKED = 'gramvault.updates.checkedAt';
const FOUND = 'gramvault.updates.latest';
const DISMISSED = 'gramvault.updates.dismissed';
/** One check per launch, whichever screen asks first. */
let checkedThisLaunch = false;

type GitHubRelease = { tag_name?: unknown; draft?: unknown; prerelease?: unknown };

export type UpdateState = {
  enabled: boolean;
  /** A newer published version, or null when this one is the newest. */
  latest: string | null;
  checkedAt: number | null;
  checking: boolean;
  failed: boolean;
  dismissed: string | null;
};

function read(key: string): string | null {
  try { return window.localStorage.getItem(key); } catch { return null; }
}

function write(key: string, value: string | null) {
  try {
    if (value === null) window.localStorage.removeItem(key);
    else window.localStorage.setItem(key, value);
  } catch { /* the choice lasts until the window closes */ }
}

/** "1.2.3" or "v1.2.3" as numbers; anything else is not a version. */
export function parseVersion(text: string): [number, number, number] | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)$/.exec(text.trim());
  return match ? [Number(match[1]), Number(match[2]), Number(match[3])] : null;
}

function newer(a: [number, number, number], b: [number, number, number]): boolean {
  for (let i = 0; i < 3; i++) if (a[i] !== b[i]) return a[i] > b[i];
  return false;
}

/**
 * The newest release above `current`, or null. Before 1.0.0 every version is
 * a pre-release, so a 0.x app is told about the other 0.x pre-releases; a
 * pre-release of 1.0.0 or later (a beta) is never offered, only stable
 * releases. Drafts never count.
 */
export function newestRelease(releases: GitHubRelease[], current: string): string | null {
  const mine = parseVersion(current);
  if (!mine) return null;
  let best: [number, number, number] | null = null;
  for (const release of releases) {
    const version = typeof release.tag_name === 'string' ? parseVersion(release.tag_name) : null;
    if (!version || release.draft === true) continue;
    if (release.prerelease === true && !(mine[0] === 0 && version[0] === 0)) continue;
    if (newer(version, mine) && (!best || newer(version, best))) best = version;
  }
  return best ? best.join('.') : null;
}

let state: UpdateState = {
  enabled: read(ENABLED) !== 'off',
  latest: read(FOUND),
  checkedAt: Number(read(CHECKED)) || null,
  checking: false,
  failed: false,
  dismissed: read(DISMISSED),
};
const listeners = new Set<() => void>();

function set(change: Partial<UpdateState>) {
  state = { ...state, ...change };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** Asks GitHub now; quietly keeps the last answer when GitHub cannot be reached. */
export async function checkNow(): Promise<void> {
  if (state.checking) return;
  set({ checking: true, failed: false });
  try {
    const current = await invoke<string>('app_version');
    const response = await fetch(API, { headers: { Accept: 'application/vnd.github+json' }, cache: 'no-store' });
    if (!response.ok) throw new Error(`GitHub answered ${response.status}`);
    const releases: unknown = await response.json();
    if (!Array.isArray(releases)) throw new Error('unexpected answer');
    const latest = newestRelease(releases as GitHubRelease[], current);
    const checkedAt = Date.now();
    write(FOUND, latest);
    write(CHECKED, String(checkedAt));
    set({ latest, checkedAt, checking: false });
  } catch {
    set({ checking: false, failed: true });
  }
}

export function setUpdatesEnabled(enabled: boolean) {
  write(ENABLED, enabled ? null : 'off');
  set({ enabled });
  if (enabled) void checkNow();
}

export function openReleases() {
  void invoke('open_about', { item: 'releases' }).catch(() => undefined);
}

/** The shared state; the first screen that uses it starts this launch's check. */
export function useUpdates(): UpdateState {
  const current = useSyncExternalStore(subscribe, () => state);
  useEffect(() => {
    if (state.enabled && !checkedThisLaunch) {
      checkedThisLaunch = true;
      void checkNow();
    }
  }, []);
  return current;
}

/** The notice over the explorer: shown once per new version, until closed. */
export function UpdateNotice() {
  const { t } = useI18n();
  const { enabled, latest, dismissed } = useUpdates();
  if (!enabled || !latest || dismissed === latest) return null;
  const dismiss = () => { write(DISMISSED, latest); set({ dismissed: latest }); };
  return <div className="toast update-toast" role="status" aria-live="polite">
    <Sparkles aria-hidden="true" className="update-icon" />
    <span>{t('updates.available', { version: latest })}</span>
    <button type="button" className="action primary" onClick={openReleases}>{t('updates.open')}</button>
    <button type="button" className="toast-close" aria-label={t('updates.dismiss')} onClick={dismiss}><X aria-hidden="true" /></button>
  </div>;
}
