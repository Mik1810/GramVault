// New versions (#82): the question asked once, the notice in the corner of
// the explorer and the switch in Settings › About. With the check on, the
// window asks GitHub's public list of releases once per launch; it sends
// nothing about the user or the archive.
//
// The MSI and the AppImage update themselves (update_supported): the notice
// downloads the new version, whose two signatures the app checks, and
// installs it when the user says so, once no transfer is running. The other
// copies (the .deb, Flatpak) open the site's Download page, a fixed address;
// the Microsoft Store copy shows nothing, as the Store updates it.
import { Channel, invoke } from '@tauri-apps/api/core';
import { AlertTriangle, Download, ExternalLink, RefreshCw, Sparkles, X } from 'lucide-react';
import { useEffect, useSyncExternalStore } from 'react';
import { size } from './Explorer';
import { useI18n } from './i18n';
import type { Status } from './live';
import { fromStore, useFromStore } from './storeInstall';
import { downloadPercent, newestRelease, parseChoice, updatesView, workRunning, type Flow, type Release, type UpdatesChoice } from './updates';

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
  /** This copy downloads and installs updates itself. */
  selfUpdate: boolean;
  flow: Flow;
};

function read(key: string): string | null {
  try { return window.localStorage.getItem(key); } catch { return null; }
}

function write(key: string, value: string) {
  try { window.localStorage.setItem(key, value); } catch { /* the choice lasts until the window closes */ }
}

let state: State = {
  choice: parseChoice(read(CHOICE)), askLater: false, latest: null, dismissed: read(DISMISSED), selfUpdate: false, flow: { phase: 'idle' },
};
let checked = false;
/** Bumped by Cancel: a download that ends after it is ignored. */
let attempt = 0;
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

let asked = false;

/** Whether this copy updates itself, asked of the app once. */
function askSupported() {
  if (asked) return;
  asked = true;
  void invoke<boolean>('update_supported').then((selfUpdate) => set({ selfUpdate }), () => undefined);
}

export function setUpdatesChoice(choice: 'on' | 'off') {
  write(CHOICE, choice);
  set({ choice });
  if (choice === 'on') void check();
}

function useUpdates(): State {
  const current = useSyncExternalStore(subscribe, () => state);
  useEffect(() => {
    askSupported();
    if (state.choice === 'on') void check();
  }, []);
  return current;
}

function openDownloadPage() {
  void invoke('open_about', { item: 'download' }).catch(() => undefined);
}

type UpdateError = { code?: string };
const code = (error: unknown) => (error as UpdateError | null)?.code;

/** Downloads the new version; the app checks both signatures before keeping it. */
async function download() {
  const mine = ++attempt;
  set({ flow: { phase: 'downloading', done: 0, total: null } });
  const progress = new Channel<{ done: number; total: number | null }>();
  progress.onmessage = ({ done, total }) => {
    if (mine === attempt && state.flow.phase === 'downloading') set({ flow: { phase: 'downloading', done, total } });
  };
  try {
    // The version downloaded and verified is the one to name from now on.
    const version = await invoke<string>('update_download', { progress });
    if (mine === attempt) set({ flow: { phase: 'ready' }, latest: version });
  } catch (error) {
    if (mine !== attempt) return;
    // GitHub lists a newer version but latest.json has no package for it:
    // the Download page, as for the copies that do not update themselves.
    if (code(error) === 'none') { openDownloadPage(); set({ flow: { phase: 'later' } }); return; }
    set({ flow: { phase: 'failed', unverified: code(error) === 'unverified' } });
  }
}

/** Installs now, or waits while a transfer runs: GramVault closes and starts again. */
async function install(status: Status | null | undefined) {
  if (workRunning(status)) { set({ flow: { phase: 'waiting' } }); return; }
  try {
    await invoke('update_install');
  } catch (error) {
    const reason = code(error);
    set({ flow: reason === 'busy' ? { phase: 'waiting' } : { phase: 'failed', unverified: reason === 'unverified' } });
  }
}

/** Until the next launch: the download is kept no further. */
function later() {
  attempt += 1;
  set({ flow: { phase: 'later' } });
}

function Close({ label, onClick }: { label: string; onClick: () => void }) {
  return <button type="button" className="toast-close" aria-label={label} title={label} onClick={onClick}><X aria-hidden="true" /></button>;
}

/** The question or the notice, at the top of the stack in the corner of the explorer. */
export function UpdateNotice({ status }: { status?: Status | null }) {
  const { t } = useI18n();
  const view = updatesView(useUpdates());
  const busy = workRunning(status);
  // Waiting for transfers: install as soon as the last one ends.
  useEffect(() => {
    if (view.kind === 'waiting' && !busy) void install(status);
  }, [view.kind, busy, status]);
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
    <Close label={t('toast.close')} onClick={() => set({ askLater: true })} />
  </div>;
  if (view.kind === 'available') return <div className="toast update-toast update-available" role="status" aria-live="polite">
    <button type="button" className="update-open" onClick={view.install ? () => void download() : openDownloadPage}>
      <Sparkles aria-hidden="true" className="update-icon" />
      <span className="update-lines"><strong>{t('updates.available', { version: view.version })}</strong>
        <span>{view.install ? t('updates.install') : t('updates.openDownload')}</span></span>
      {view.install ? <Download aria-hidden="true" className="update-end" /> : <ExternalLink aria-hidden="true" className="update-end" />}
    </button>
    <Close label={t('toast.close')} onClick={() => { write(DISMISSED, view.version); set({ dismissed: view.version }); }} />
  </div>;
  if (view.kind === 'downloading') {
    const percent = downloadPercent(view.done, view.total);
    return <div className="toast update-toast" role="status" aria-live="polite">
      <Download aria-hidden="true" className="update-icon" />
      <div className="update-ask">
        <strong>{t('updates.downloading', { version: view.version })}</strong>
        <div className="update-progress">
          <div className="progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
            <div className={`progress-fill${percent === null ? ' indeterminate' : ''}`} style={percent === null ? undefined : { width: `${percent}%` }} />
          </div>
          <span>{view.total ? t('updates.progress', { done: size(String(view.done)), total: size(String(view.total)) }) : size(String(view.done))}</span>
        </div>
      </div>
      <Close label={t('updates.cancel')} onClick={later} />
    </div>;
  }
  if (view.kind === 'ready') return <div className="toast update-toast" role="status" aria-live="polite">
    <Sparkles aria-hidden="true" className="update-icon" />
    <div className="update-ask">
      <strong>{t('updates.ready', { version: view.version })}</strong>
      <span>{t('updates.readyText')}</span>
      <div className="update-buttons">
        <button type="button" className="action" onClick={later}>{t('updates.later')}</button>
        <button type="button" className="action primary" onClick={() => void install(status)}>{t('updates.restart')}</button>
      </div>
    </div>
  </div>;
  if (view.kind === 'waiting') return <div className="toast update-toast" role="status" aria-live="polite">
    <RefreshCw aria-hidden="true" className="update-icon" />
    <div className="update-ask">
      <strong>{t('updates.waiting')}</strong>
      <span>{t('updates.waitingText')}</span>
      <div className="update-buttons"><button type="button" className="action" onClick={later}>{t('updates.cancel')}</button></div>
    </div>
  </div>;
  if (view.kind === 'failed') return <div className="toast update-toast failed" role="alert">
    <AlertTriangle aria-hidden="true" className="update-icon update-danger" />
    <div className="update-ask">
      <strong>{t('updates.failed')}</strong>
      <span>{view.unverified ? t('updates.unverified') : t('updates.failedText')}</span>
      <div className="update-buttons">
        <button type="button" className="action" onClick={openDownloadPage}>{t('updates.openDownload')}</button>
        <button type="button" className="action primary" onClick={() => void download()}>{t('updates.retry')}</button>
      </div>
    </div>
    <Close label={t('toast.close')} onClick={later} />
  </div>;
  return null;
}

/** Settings › About: the check on or off, in a card of its own; none from the Store. */
export function UpdatesCard() {
  const { t } = useI18n();
  const { choice, selfUpdate } = useUpdates();
  const on = choice === 'on';
  if (useFromStore() !== false) return null;
  return <section className="settings-card">
    <div className="settings-switch-head">
      <h2 id="updates-title"><RefreshCw aria-hidden="true" />{t('updates.switchTitle')}</h2>
      <span className="settings-switch-state">{on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby="updates-title"
        onClick={() => setUpdatesChoice(on ? 'off' : 'on')}><span /></button>
    </div>
    <p className="hint">{selfUpdate ? t('updates.switchHintInstall') : t('updates.switchHint')}</p>
  </section>;
}
