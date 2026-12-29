// Synced folders (#96), a section of Settings: folders of this PC copied into
// the open archive, when the user asks after seeing what changes, or by itself
// for those set to automatic.
import { invoke } from '@tauri-apps/api/core';
import { AlertTriangle, ChevronDown, ChevronRight, FileText, Folder, FolderSync, Loader2, PauseCircle, Plus } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { remaining } from './EditBar';
import { size } from './Explorer';
import { dateFormat, numberFormat, useI18n } from './i18n';
import { ErrorMessage, errorText, toUserError, type UserError } from './i18n/errors';
import { ExcludeDialog } from './ExcludeDialog';
import { AddFolderDialog } from './AddFolderDialog';
import { offline, type Live } from './live';
import { More } from './Overflow';
import { SyncReview } from './SyncReview';
import { exclusionSummary, folderName, idle, needsRows, percent, reason, sampled, sentBytes, shownFolder, speed, visibleRows, working, type Exclusions, type Sample, type SyncFolder, type SyncRow, type SyncStatus } from './sync';

const count = numberFormat({ maximumFractionDigits: 0 });
const day = dateFormat({ day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit' });
/** A file left out: its name, its folder, and why. */
const ROW = 32;
const HEIGHT = 240;
const BLOCK = 100;

/** The files left out: asked for in blocks, only the rows in view are drawn. */
function Rows({ total, label }: { total: number; label: string }) {
  const { t } = useI18n();
  const [rows, setRows] = useState<SyncRow[]>([]);
  const [top, setTop] = useState(0);
  const [done, setDone] = useState(false);
  const [error, setError] = useState<UserError | null>(null);
  const asking = useRef(false);
  const height = ROW;
  useEffect(() => {
    if (done || error || asking.current || !needsRows(top, HEIGHT, height, rows.length, total)) return;
    asking.current = true;
    void invoke<SyncRow[]>('sync_page', { skipped: true, offset: rows.length, limit: BLOCK }).then((more) => {
      asking.current = false;
      if (more.length === 0) setDone(true);
      else setRows((current) => [...current, ...more]);
    }, (reason) => { asking.current = false; setError(toUserError(reason)); });
  }, [top, rows.length, total, done, height, error]);
  const [first, last] = visibleRows(top, HEIGHT, height, rows.length);
  if (error) return <div>
    <ErrorMessage error={error} />
    <button type="button" className="action" onClick={() => setError(null)}>{t('common.reload')}</button>
  </div>;
  return <div className="sync-rows" tabIndex={0} aria-label={label} style={{ height: Math.min(HEIGHT, Math.max(1, total) * height + 8) }}
    onScroll={(event) => setTop(event.currentTarget.scrollTop)}>
    <ul style={{ paddingTop: first * height, paddingBottom: (rows.length - last) * height }}>
      {rows.slice(first, last).map((row) => {
        const own = folderName(row.path);
        const folder = shownFolder(row.path.slice(0, Math.max(0, row.path.lastIndexOf('/'))));
        return <li key={row.path} style={{ height }} title={shownFolder(row.path)}>
          <AlertTriangle aria-hidden="true" />
          <span className="sync-path">{own}</span>
          <span className="hint sync-path sync-where">{folder}</span>
          <span className="hint sync-why">{t(`sync.reasons.${reason(row.kind)}`)}</span>
        </li>;
      })}
    </ul>
    {rows.length < total && !done && <p className="hint sync-loading"><Loader2 className="spinning" aria-hidden="true" />{t('sync.loading')}</p>}
  </div>;
}

/** How far a running sync is: share and time left above the bar, the file
 * being sent, bytes and speed below it. */
function Running({ status, live, name }: { status: SyncStatus; live: Live; name: string }) {
  const { t } = useI18n();
  const progress = useRef<{ preview: number; sent: number; samples: Sample[] }>({ preview: 0, sent: 0, samples: [] });
  if (progress.current.preview !== status.preview) progress.current = { preview: status.preview, sent: 0, samples: [] };
  const sent = sentBytes(status, live.status?.transfer ?? null, progress.current.sent);
  progress.current.sent = sent;
  progress.current.samples = sampled(progress.current.samples, performance.now(), sent);
  const rate = speed(progress.current.samples);
  const share = percent(status, sent);
  return <div className="sync-progress" role="status">
    <div className="sync-line">
      <span className="sync-grow">{t('sync.progress', { percent: share, done: count.format(status.uploaded), total: count.format(status.files) })}</span>
      <span>{rate > 0 && status.bytes > sent ? remaining((status.bytes - sent) / rate) : ''}</span>
    </div>
    <div className="progress-track" role="progressbar" aria-label={t('sync.progressLabel', { name })}
      aria-valuemin={0} aria-valuemax={100} aria-valuenow={share}>
      <div className="progress-fill" style={{ width: `${share}%` }} />
    </div>
    {status.bytes > 0 && <div className="sync-line hint">
      <span className="sync-grow sync-path" title={status.current ?? undefined}>{status.current?.replaceAll('/', '\\') ?? ''}</span>
      <span>{[t('transfers.sizeOf', { done: size(String(sent)), total: size(String(status.bytes)) }),
        rate > 0 ? t('sync.speed', { speed: size(String(Math.round(rate))) }) : ''].filter(Boolean).join(' - ')}</span>
    </div>}
  </div>;
}

export function SyncSettings({ live, vault }: { live: Live; vault: string }) {
  const { t } = useI18n();
  const [folders, setFolders] = useState<SyncFolder[] | null>(null);
  const [status, setStatus] = useState<SyncStatus>(idle);
  const [error, setError] = useState<UserError | null>(null);
  const [adding, setAdding] = useState(false);
  /** The folder whose exclusions are shown. */
  const [excluding, setExcluding] = useState<string | null>(null);
  /** The folder whose row is open, and the one showing its failed files. */
  const [open, setOpen] = useState<string | null>(null);
  const [listing, setListing] = useState<string | null>(null);
  /** The switch being saved: it takes no other click meanwhile. */
  const [switching, setSwitching] = useState<string | null>(null);
  /** Why a switch could not be turned, said beside it. */
  const [refused, setRefused] = useState<{ id: string; error: UserError } | null>(null);
  const writable = !!live.status?.snapshot?.write_authorized;
  const unavailable = !writable || offline(live);

  const fail = useCallback((reason: unknown) => setError(toUserError(reason)), []);
  const asked = useRef(0);
  const reload = useCallback(() => {
    const request = ++asked.current;
    return invoke<SyncFolder[]>('sync_list').then(
      (list) => { if (request === asked.current) setFolders(list); },
      (reason) => { if (request === asked.current) fail(reason); });
  }, [fail]);
  const ask = useCallback(() => {
    void invoke<SyncStatus>('sync_status').then(setStatus, fail);
  }, [fail]);

  // A sync may be running already, or start by itself while the page is open.
  useEffect(() => {
    if (!writable) return;
    void reload();
    ask();
  }, [writable, vault, live.catalogGeneration, reload, ask]);
  useEffect(() => {
    if (!writable) return;
    const timer = window.setInterval(ask, working(status.phase) ? 700 : 2000);
    return () => window.clearInterval(timer);
  }, [writable, status.phase, ask]);
  useEffect(() => {
    if (writable && !working(status.phase)) void reload();
  }, [writable, status.phase, status.folder, status.waiting, status.results, reload]);

  function start(id: string) {
    setError(null);
    void invoke('sync_scan', { id }).then(ask, fail);
  }
  function dismiss() {
    void invoke('sync_dismiss', { preview: status.preview }).then(ask, fail);
  }
  function confirm() {
    void invoke('sync_apply', { preview: status.preview }).then(ask, (reason) => { fail(reason); dismiss(); });
  }
  function automatic(id: string, on: boolean) {
    setFolders((current) => current?.map((folder) => folder.id === id ? { ...folder, automatic: on, paused: null } : folder) ?? null);
    setError(null);
    setRefused(null);
    setSwitching(id);
    void invoke('sync_set_automatic', { id, on })
      .then(reload, (reason) => { setRefused({ id, error: toUserError(reason) }); return reload(); })
      .finally(() => setSwitching(null));
  }

  /** What was saved is shown at once; a list asked for before is dropped. */
  function excludedSaved(id: string, exclude: Exclusions) {
    asked.current += 1;
    setFolders((current) => current?.map((folder) => folder.id === id ? { ...folder, exclude, paused: null } : folder) ?? null);
    void reload();
  }

  if (!writable) return <p className="hint">{t('sync.readOnly')}</p>;
  const current = folders?.find((folder) => folder.id === status.folder);
  const name = current ? folderName(current.source) : '';
  const excluded = folders?.find((folder) => folder.id === excluding);
  return <>
    <div className="sync-line">
      <p className="hint settings-scope sync-grow">{t('sync.intro')}</p>
      {!!folders?.length && <button className="action" onClick={() => setAdding(true)}><Plus aria-hidden="true" />{t('sync.addFolder')}</button>}
    </div>
    <ErrorMessage error={error} />
    {folders?.length === 0 && <section className="settings-card">
      <h2><FolderSync aria-hidden="true" />{t('sync.empty.title')}</h2>
      <p className="hint">{t('sync.empty.text')}</p>
      <div><button className="action primary" onClick={() => setAdding(true)}><Plus aria-hidden="true" />{t('sync.addFolder')}</button></div>
    </section>}
    {folders?.map((folder) => {
      const mine = status.folder === folder.id ? status : idle;
      const title = folderName(folder.source);
      const running = working(mine.phase);
      const waits = !running && !!folder.paused;
      const failed = !running && !waits && folder.failed_count > 0;
      const expanded = open === folder.id;
      const busy = unavailable || working(status.phase) || folder.target === null;
      const route = `${folder.source} → ${folder.target === null ? t('sync.targetMissing') : [t('sync.archive'), ...folder.target].join(' / ')}`;
      return <section key={folder.id} className="settings-card">
        <div className="sync-line">
          <button type="button" className="icon-button" aria-expanded={expanded} aria-label={t('sync.details', { name: title })}
            onClick={() => setOpen(expanded ? null : folder.id)}>
            {expanded ? <ChevronDown aria-hidden="true" /> : <ChevronRight aria-hidden="true" />}</button>
          <div className="sync-grow">
            <h2><Folder aria-hidden="true" />{title}</h2>
            <span className="hint sync-route">{route}</span>
            {mine.phase === 'scanning' ? <span className="hint sync-state" role="status"><Loader2 className="spinning" aria-hidden="true" />{t('sync.checking', { count: mine.seen })}</span>
              : mine.phase === 'applying' ? null
              : mine.phase === 'failed' ? <ErrorMessage error={mine.error as UserError | null} />
              // What "Stop" left is said before the pause it keeps.
              : waits && !(mine.phase === 'done' && mine.stopped) ? <span className="hint attention sync-state"><PauseCircle aria-hidden="true" />{t('sync.paused', { modified: count.format(folder.paused!.modified), total: count.format(folder.paused!.total) })}</span>
              : mine.phase === 'done' ? <span className="hint">{mine.stopped
                ? t('sync.interrupted', { uploaded: count.format(mine.uploaded) })
                : mine.uploaded > 0 || mine.skipped > 0 ? t('sync.done', { count: mine.uploaded }) : t('sync.doneNothing')}
                {mine.skipped > 0 && <>, <span className="hint attention">{t('sync.doneSkipped', { count: mine.skipped })}</span></>}</span>
              : folder.error ? <ErrorMessage error={{ code: folder.error }} />
              : failed ? <span className="hint attention sync-state"><AlertTriangle aria-hidden="true" />{t('sync.failedFiles', { count: folder.failed_count })}</span>
              : <span className="hint">{folder.finished_at ? t('sync.last', { date: day.format(new Date(folder.finished_at)) }) : t('sync.never')}</span>}
          </div>
          {running ? <button className="action" onClick={() => void invoke('sync_stop', { preview: mine.preview }).then(ask, fail)}>{t('sync.stop')}</button>
            : waits ? <button className="action primary" disabled={busy} onClick={() => start(folder.id)}>{t('sync.reviewChanges')}</button>
            : failed ? <button className="action" onClick={() => { setOpen(folder.id); setListing(listing === folder.id ? null : folder.id); }}>{t('sync.showFailed')}</button>
            : <button className="action" disabled={busy} onClick={() => start(folder.id)}>{t('sync.now')}</button>}
          <More label={t('sync.more', { name: title })} items={(done) => <>
            {failed && <button type="button" role="menuitem" disabled={busy} onClick={() => { done(); start(folder.id); }}>{t('sync.now')}</button>}
            <button type="button" role="menuitem" onClick={() => { done(); void invoke('sync_open', { id: folder.id }).catch(fail); }}>{t('sync.openFolder')}</button>
            <button type="button" role="menuitem" disabled={running} onClick={() => { done(); void invoke('sync_remove', { id: folder.id }).then(reload, fail); }}>{t('sync.remove')}</button>
          </>} />
        </div>
        {mine.phase === 'applying' && <Running status={mine} live={live} name={title} />}
        {failed && listing === folder.id && <ul className="hint sync-panel">{folder.failed.map((path) => <li key={path}>{path.replaceAll('/', '\\')}</li>)}</ul>}
        {expanded && mine.phase === 'done' && mine.skipped > 0 && <div className="sync-panel">
          <Rows key={mine.preview} total={mine.skipped} label={t('sync.skippedList')} />
        </div>}
        {expanded && <div className="sync-panel sync-line sync-setting">
          <div className="sync-grow">
            <span id={`sync-auto-${folder.id}`}>{t('sync.automatic')}</span>
            <span className="hint">{t('sync.automaticHint')}</span>
          </div>
          <button type="button" role="switch" className="switch" aria-checked={folder.automatic} aria-labelledby={`sync-auto-${folder.id}`}
            disabled={switching !== null} onClick={() => automatic(folder.id, !folder.automatic)}><span /></button>
        </div>}
        {expanded && <div className="sync-panel sync-line sync-setting">
          <div className="sync-grow">
            <span>{t('sync.exclude.row')}</span>
            <span className="hint sync-path" title={exclusionSummary(folder.exclude) || undefined}>{exclusionSummary(folder.exclude) || t('sync.exclude.none')}</span>
          </div>
          <button type="button" className="action" onClick={() => setExcluding(folder.id)}>{t('sync.exclude.edit')}</button>
        </div>}
        {expanded && refused?.id === folder.id && <div className="sync-panel"><ErrorMessage error={refused.error} /></div>}
      </section>;
    })}
    {folders === null && !error && <p className="hint"><FileText aria-hidden="true" />{t('sync.loading')}</p>}
    {excluded && <ExcludeDialog folder={excluded} close={() => setExcluding(null)} saved={(exclude) => excludedSaved(excluded.id, exclude)} />}
    {adding && <AddFolderDialog vault={vault} close={() => setAdding(false)} added={() => { setAdding(false); reload(); }} />}
    {status.phase === 'ready' && !status.automatic && current && <SyncReview key={status.preview} name={name} target={current.target} status={status} confirm={confirm} close={dismiss}
      failed={(error) => live.notify?.(t('sync.review.notRead', { name, error: errorText(error) }), error)}
      skipped={<Rows total={status.skipped} label={t('sync.skippedList')} />} />}
  </>;
}
