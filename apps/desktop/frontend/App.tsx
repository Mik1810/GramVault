import { invoke, isTauri } from '@tauri-apps/api/core';
import { X } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { ArchiveSwitcher } from './Archives';
import type { NewArchive } from './ArchiveEncryption';
import { CatalogExplorer, type Source } from './CatalogExplorer';
import { Explorer } from './Explorer';
import { Advanced } from './Advanced';
import { Opening } from './OpeningScreen';
import { ProxyDialog } from './ProxySettings';
import { openingAfter, openingAnimation, type OpeningPhase } from './opening';
import { Start } from './Start';
import { useLive } from './live';
import { restoreExplorer } from './shellFolders';
import { folderEntries, folderPath } from './demo';
import { locale, sorter, t, useI18n } from './i18n';
import { errorText, toUserError } from './i18n/errors';

const collator = sorter({ numeric: true, sensitivity: 'base' });

function demoFolders(id: string) {
  return folderEntries(id).filter((entry) => entry.kind === 'folder');
}

function DemoExplorer({ switchArchive }: { switchArchive?: () => void }) {
  const [folderId, setFolderId] = useState('uni');
  const [selectedId, select] = useState<string | null>('algorithms');
  const [expanded, setExpanded] = useState(() => new Set(['root', 'docs']));
  const [query, setQuery] = useState('');
  const [ascending, setAscending] = useState(true);
  const prefix = query.trim().normalize('NFC').toLocaleLowerCase(locale());
  const shown = folderEntries(folderId).filter((entry) => entry.name.normalize('NFC').toLocaleLowerCase(locale()).startsWith(prefix)).sort((left, right) => {
    if (left.kind !== right.kind) return left.kind === 'folder' ? -1 : 1;
    return collator.compare(left.name, right.name) * (ascending ? 1 : -1);
  });

  function navigate(id: string) {
    setFolderId(id);
    select(null);
    setQuery('');
    setExpanded((previous) => new Set([...previous, ...folderPath(id).slice(0, -1).map((folder) => folder.id)]));
  }

  function toggle(id: string) {
    setExpanded((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  return <Explorer path={folderPath(folderId)} shown={shown} selectedId={selectedId} select={select}
    query={query} search={(text) => { setQuery(text); select(null); }} ascending={ascending}
    sort={() => setAscending((value) => !value)} navigate={navigate} toggle={toggle} folders={demoFolders}
    expanded={expanded} switchArchive={switchArchive} />;
}

/** Read-only catalogs on this PC, for browsing without Telegram. */
function OfflineLauncher({ open, demo, back }: { open: (source: Source) => void; demo: () => void; back: () => void }) {
  const [sources, setSources] = useState<Source[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    void invoke<Source[]>('catalog_sources').then((list) => { if (active) setSources(list); },
      (reason: unknown) => { if (active) setError(errorText(toUserError(reason))); });
    return () => { active = false; };
  }, []);

  return <main className="catalog-launcher">
    <section className="catalog-card">
      <p className="section-label">GramVault</p>
      <h1>{t('offline.title')}</h1>
      <p>{t('offline.text')}</p>
      {error ? <p role="alert">{error}</p> : sources === null ? <p role="status">{t('offline.searching')}</p>
        : sources.length === 0 ? <p>{t('offline.none')}</p>
        : <ul>{sources.map((source) => <li key={`${source.account}:${source.vault}`}>
          <button className="action" onClick={() => open(source)}>{t('offline.archive', { id: source.vault.slice(0, 8) })}</button>
        </li>)}</ul>}
      <div className="actions">
        <button className="action primary" onClick={back}>{t('offline.back')}</button>
        <button className="action" onClick={demo}>{t('offline.demo')}</button>
      </div>
    </section>
  </main>;
}

type Screen = { kind: 'start'; pick: boolean; chat?: number; create?: string; credentials?: boolean } | { kind: 'explorer'; source: Source } | { kind: 'advanced'; source: Source | null }
  | { kind: 'offline' } | { kind: 'demo' };

function CatalogLauncher() {
  const live = useLive();
  const [dismissedGap, setDismissedGap] = useState<number>();
  const [screen, setScreen] = useState<Screen>({ kind: 'start', pick: false });
  const pendingEncryption = useRef<NewArchive['encryption']>(undefined);
  const takeEncryption = useCallback(() => {
    const encryption = pendingEncryption.current;
    pendingEncryption.current = undefined;
    return encryption;
  }, []);
  // At launch the opening covers the window until there is something to show:
  // the archive, or a page of the start screen.
  const [opening, setOpening] = useState<OpeningPhase>('unknown');
  const startWaits = useCallback((waits: boolean) => setOpening((phase) => openingAfter(phase, waits)), []);
  // Above the screens, which change while it is open.
  const [proxyOpen, setProxyOpen] = useState(false);
  const openProxy = useCallback(() => setProxyOpen(true), []);
  const openingGone = useCallback(() => setOpening('over'), []);
  const ready = useCallback((source: Source) => {
    setScreen({ kind: 'explorer', source });
    startWaits(false);
  }, [startWaits]);
  const goOffline = useCallback(() => {
    pendingEncryption.current = undefined;
    setScreen({ kind: 'offline' });
    startWaits(false);
  }, [startWaits]);
  // File Explorer folders (#52): back on at launch once signed in, if they were on.
  const signedIn = !!live.status?.snapshot?.account_verified;
  useEffect(() => { if (signedIn) void restoreExplorer(); }, [signedIn]);
  // The menu of the icon in the notification area follows the language (Windows).
  const { language } = useI18n();
  useEffect(() => {
    void invoke('tray_labels', { open: t('tray.open'), quit: t('tray.quit') }).catch(() => undefined);
  }, [language]);
  // After "Esci da Telegram" the session is gone: back to sign-in.
  const loggedOut = live.results.find((item) => item.command === 'logout' && item.ok);
  const seenLogout = useRef(loggedOut);
  // "Cambia credenziali API" logs out, then the setup opens on the credentials.
  const credentialsNext = useRef(false);
  useEffect(() => {
    if (!loggedOut || loggedOut === seenLogout.current) return;
    seenLogout.current = loggedOut;
    pendingEncryption.current = undefined;
    setScreen({ kind: 'start', pick: false, credentials: credentialsNext.current });
    credentialsNext.current = false;
  }, [loggedOut]);
  const changeCredentials = useCallback(() => {
    credentialsNext.current = true;
    void live.send({ command: 'logout' }).then((queued) => { if (!queued) credentialsNext.current = false; });
  }, [live]);
  // The session thread has ended (logout, or closed elsewhere): an open
  // archive can no longer be edited, so go back to the start screen, which
  // starts a new session and asks for sign-in when needed.
  const sessionClosed = !!live.status && !live.status.running && live.status.snapshot?.state === 'Closed';
  useEffect(() => {
    if (sessionClosed && (screen.kind === 'explorer' || screen.kind === 'advanced')) setScreen({ kind: 'start', pick: false });
  }, [sessionClosed, screen.kind]);
  // The start page begins one session: a new page for the next, also when the
  // session was ended from the phone while that page was there.
  const [session, setSession] = useState(0);
  // Whoever signed out knows the setup already: its pages, without the steps.
  const [again, setAgain] = useState(false);
  const ended = !!live.status?.ended;
  useEffect(() => { if (ended) { setSession((count) => count + 1); setAgain(true); } }, [ended]);
  useEffect(() => { if (loggedOut) setAgain(true); }, [loggedOut]);

  function renderScreen() {
    switch (screen.kind) {
      case 'demo': return <DemoExplorer switchArchive={() => setScreen({ kind: 'offline' })} />;
      case 'offline': return <OfflineLauncher open={(source) => setScreen({ kind: 'explorer', source })}
        demo={() => setScreen({ kind: 'demo' })} back={() => setScreen({ kind: 'start', pick: false })} />;
      case 'advanced': return <Advanced live={live}
        back={() => setScreen(screen.source ? { kind: 'explorer', source: screen.source } : { kind: 'start', pick: false })}
        changeCredentials={changeCredentials} />;
      case 'explorer': return <CatalogExplorer key={`${screen.source.account}:${screen.source.vault}`} source={screen.source} live={live}
        settings={() => setScreen({ kind: 'advanced', source: screen.source })}
        archives={<ArchiveSwitcher live={live} open={(chat) => setScreen({ kind: 'start', pick: true, chat })}
          create={(archive) => {
            pendingEncryption.current = archive.encryption;
            setScreen({ kind: 'start', pick: true, create: archive.title });
          }} />} />;
      case 'start': return <Start key={`${session}:${screen.pick}:${screen.chat ?? ''}:${screen.create ?? ''}:${screen.credentials ? 'api' : ''}`} live={live} ready={ready} again={again} pick={screen.pick} chat={screen.chat} create={screen.create}
        takeEncryption={takeEncryption} credentialsFirst={screen.credentials} covered={opening === 'waiting'} waits={startWaits} offline={goOffline} proxy={openProxy} demo={() => setScreen({ kind: 'demo' })} />;
    }
  }

  const gap = live.resultsGap;
  return <>
    {renderScreen()}
    {(opening === 'waiting' || opening === 'leaving') && <Opening live={live} animated={openingAnimation()} ready={opening === 'leaving'} offline={goOffline} proxy={openProxy} gone={openingGone} />}
    {proxyOpen && <ProxyDialog close={() => setProxyOpen(false)} changed={() => { if (!live.status?.running && live.status?.problem) live.start(); }} />}
    {gap !== undefined && gap !== dismissedGap && <div className="toasts results-gap">
      <div className="toast failed" role="status" aria-live="polite">
        <span>{t('toast.resultsGap')}</span>
        <button className="toast-close" aria-label={t('toast.close')} title={t('toast.close')} onClick={() => setDismissedGap(gap)}><X aria-hidden="true" /></button>
      </div>
    </div>}
  </>;
}
export function App() {
  return isTauri() ? <CatalogLauncher /> : <DemoExplorer />;
}
