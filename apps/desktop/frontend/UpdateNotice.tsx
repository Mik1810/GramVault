// New versions (#82): the question asked once, the notice in the corner of
// the explorer and the switch in Settings › About. With the check on, the
// window asks GitHub's public list of releases once per launch; it sends
// nothing about the user or the archive, and downloads or installs nothing.
// The notice opens the site's Download page, a fixed address.
import { invoke } from '@tauri-apps/api/core';
import { ExternalLink, RefreshCw, Sparkles, X } from 'lucide-react';
import { useEffect, useSyncExternalStore } from 'react';
import { useI18n } from './i18n';
import { fromStore, useFromStore } from './storeInstall';
import { newestRelease, parseChoice, updatesView, type Release, type UpdatesChoice } from './updates';

const RELEASES = 'https://api.github.com/repos/Mik1810/GramVault/releases?per_page=30';
const CHOICE = 'gramvault.updates';
const DISMISSED = 'gramvault.updates.dismissed';

type State = {
  choice: UpdatesChoice;
  /** The question was closed with the X: it comes back at the next launch. */
  askLater: boolean;
  /** The newest version found by this launch's check. */
  latest: string | null;
  dismissed: string | null;
};

function read(key: string): string | null {
  try { return window.localStorage.getItem(key); } catch { return null; }
}

function write(key: string, value: string) {
  try { window.localStorage.setItem(key, value); } catch { /* the choice lasts until the window closes */ }
}

let state: State = { choice: parseChoice(read(CHOICE)), askLater: false, latest: null, dismissed: read(DISMISSED) };
let checked = false;
const listeners = new Set<() => void>();

function set(change: Partial<State>) {
  state = { ...state, ...change };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** Asks GitHub once per launch; when it cannot be reached, nothing shows. */
async function check() {
  if (checked) return;
  checked = true;
  // From the Store the Store updates GramVault: GitHub is never asked.
  if (await fromStore()) return;
  try {
    const current = await invoke<string>('app_version');
    const response = await fetch(RELEASES, { headers: { Accept: 'application/vnd.github+json' }, cache: 'no-store' });
    if (!response.ok) return;
    const releases: unknown = await response.json();
    if (Array.isArray(releases)) set({ latest: newestRelease(releases as Release[], current) });
  } catch { /* offline or GitHub unavailable: try again at the next launch */ }
}

export function setUpdatesChoice(choice: 'on' | 'off') {
  write(CHOICE, choice);
  set({ choice });
  if (choice === 'on') void check();
}

function useUpdates(): State {
  const current = useSyncExternalStore(subscribe, () => state);
  useEffect(() => { if (state.choice === 'on') void check(); }, []);
  return current;
}

function openDownloadPage() {
  void invoke('open_about', { item: 'download' }).catch(() => undefined);
}

/** The question or the notice, at the top of the stack in the corner of the explorer. */
export function UpdateNotice() {
  const { t } = useI18n();
  const view = updatesView(useUpdates());
  // Nothing until it is known that GramVault did not come from the Store.
  if (useFromStore() !== false) return null;
  if (view.kind === 'ask') return <div className="toast update-toast" role="dialog" aria-labelledby="update-ask-title">
    <RefreshCw aria-hidden="true" className="update-icon" />
    <div className="update-ask">
      <strong id="update-ask-title">{t('updates.askTitle')}</strong>
      <span>{t('updates.askText')}</span>
      <div className="update-buttons">
        <button type="button" className="action" onClick={() => setUpdatesChoice('off')}>{t('updates.no')}</button>
        <button type="button" className="action primary" onClick={() => setUpdatesChoice('on')}>{t('updates.turnOn')}</button>
      </div>
    </div>
    <button type="button" className="toast-close" aria-label={t('toast.close')} title={t('toast.close')} onClick={() => set({ askLater: true })}><X aria-hidden="true" /></button>
  </div>;
  if (view.kind === 'available') return <div className="toast update-toast update-available" role="status" aria-live="polite">
    <button type="button" className="update-open" onClick={openDownloadPage}>
      <Sparkles aria-hidden="true" className="update-icon" />
      <span className="update-lines"><strong>{t('updates.available', { version: view.version })}</strong><span>{t('updates.openDownload')}</span></span>
      <ExternalLink aria-hidden="true" className="update-end" />
    </button>
    <button type="button" className="toast-close" aria-label={t('toast.close')} title={t('toast.close')}
      onClick={() => { write(DISMISSED, view.version); set({ dismissed: view.version }); }}><X aria-hidden="true" /></button>
  </div>;
  return null;
}

/** Settings › About: the check on or off, in a card of its own; none from the Store. */
export function UpdatesCard() {
  const { t } = useI18n();
  const on = useUpdates().choice === 'on';
  if (useFromStore() !== false) return null;
  return <section className="settings-card">
    <div className="settings-switch-head">
      <h2 id="updates-title"><RefreshCw aria-hidden="true" />{t('updates.switchTitle')}</h2>
      <span className="settings-switch-state">{on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby="updates-title"
        onClick={() => setUpdatesChoice(on ? 'off' : 'on')}><span /></button>
    </div>
    <p className="hint">{t('updates.switchHint')}</p>
  </section>;
}
