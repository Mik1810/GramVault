// Synced folders (#96), a section of Settings: folders of this PC copied into
// the open archive, when the user asks after seeing what changes, or by itself
// for those set to automatic.
import { invoke } from '@tauri-apps/api/core';
import { AlertTriangle, ChevronDown, ChevronRight, FileText, FileType, Folder, FolderOpen, FolderSync, Loader2, PauseCircle, Plus, X } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { remaining } from './EditBar';
import { size } from './Explorer';
import { fileIcon } from './fileIcons';
import { dateFormat, numberFormat, useI18n } from './i18n';
import { ErrorMessage, toUserError, type UserError } from './i18n/errors';
import { offline, type Live } from './live';
import { More } from './Overflow';
import { exclusionSummary, folderName, hasChanges, idle, needsRows, percent, reason, sampled, sentBytes, shownExtension, shownFolder, speed, visibleRows, working, type Exclusions, type Sample, type SyncFolder, type SyncRow, type SyncStatus } from './sync';

const count = numberFormat({ maximumFractionDigits: 0 });
const day = dateFormat({ day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit' });
const ROW = 32;
/** A file left out takes two lines: its path, and why. */
const SKIPPED_ROW = 44;
const HEIGHT = 240;
const BLOCK = 100;

function Dialog({ title, close, children, actions }: { title: string; close: () => void; children: ReactNode; actions: ReactNode }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const element = dialog.current!;
    const opener = document.activeElement;
    element.showModal();
    return () => {
      element.close();
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, []);
  return <dialog ref={dialog} className="dialog-backdrop archive-dialog-shell" aria-label={title}
    onCancel={(event) => { event.preventDefault(); close(); }}>
    <div className="dialog sync-dialog">
      <h2>{title}</h2>
      {children}
      <div className="dialog-actions">{actions}</div>
    </div>
  </dialog>;
}

/** The files of a preview or those left out: asked for in blocks, only the
 * rows in view are drawn. */
function Rows({ skipped, total, label, failing }: { skipped: boolean; total: number; label: string; failing?: (failed: boolean) => void }) {
  const { t } = useI18n();
  const [rows, setRows] = useState<SyncRow[]>([]);
  const [top, setTop] = useState(0);
  const [done, setDone] = useState(false);
  const [error, setError] = useState<UserError | null>(null);
  const asking = useRef(false);
  const height = skipped ? SKIPPED_ROW : ROW;
  useEffect(() => {
    if (done || error || asking.current || !needsRows(top, HEIGHT, height, rows.length, total)) return;
    asking.current = true;
    void invoke<SyncRow[]>('sync_page', { skipped, offset: rows.length, limit: BLOCK }).then((more) => {
      asking.current = false;
      if (more.length === 0) setDone(true);
      else setRows((current) => [...current, ...more]);
    }, (reason) => { asking.current = false; setError(toUserError(reason)); failing?.(true); });
  }, [top, rows.length, total, skipped, done, height, error, failing]);
  const [first, last] = visibleRows(top, HEIGHT, height, rows.length);
  if (error) return <div>
    <ErrorMessage error={error} />
    <button type="button" className="action" onClick={() => { setError(null); failing?.(false); }}>{t('common.reload')}</button>
  </div>;
  return <div className="sync-rows" tabIndex={0} aria-label={label} style={{ height: Math.min(HEIGHT, Math.max(1, total) * height + 8) }}
    onScroll={(event) => setTop(event.currentTarget.scrollTop)}>
    <ul style={{ paddingTop: first * height, paddingBottom: (rows.length - last) * height }}>
      {rows.slice(first, last).map((row) => {
        const name = row.path.replaceAll('/', '\\');
        return <li key={row.path} style={{ height }}>
          {skipped ? <AlertTriangle aria-hidden="true" /> : <img src={fileIcon(folderName(row.path))} alt="" />}
          {skipped ? <span className="sync-path sync-left" title={name}>
            <span className="sync-path">{name}</span><span className="hint sync-path">{t(`sync.reasons.${reason(row.kind)}`)}</span>
          </span> : <>
            <span className="sync-path" title={name}>{name}</span>
            <span className="hint">{t(`sync.changes.${row.kind === 'modified' || row.kind === 'trashed' || row.kind === 'renamed' || row.kind === 'moved' ? row.kind : 'new'}`)}</span>
            <span className="hint sync-size">{row.size === null ? '' : size(String(row.size))}</span>
          </>}
        </li>;
      })}
    </ul>
    {rows.length < total && !done && <p className="hint sync-loading"><Loader2 className="spinning" aria-hidden="true" />{t('sync.loading')}</p>}
  </div>;
}

type ArchiveFolder = { id: string; name: string };
type Source = { account: string; vault: string };

/** A folder of the open archive, one level at a time. */
function ArchivePicker({ vault, choose, close }: { vault: string; choose: (folder: { id: string; path: string[] }) => void; close: () => void }) {
  const { t } = useI18n();
  const [source, setSource] = useState<Source | null>(null);
  const [path, setPath] = useState<ArchiveFolder[]>([]);
  const [folders, setFolders] = useState<ArchiveFolder[] | null>(null);
  const [error, setError] = useState<UserError | null>(null);
  const fail = useCallback((reason: unknown) => setError(toUserError(reason)), []);

  useEffect(() => {
    void invoke<Source[]>('catalog_sources').then(async (sources) => {
      const found = sources.find((item) => item.vault === vault);
      if (!found) throw { code: 'catalog_missing' };
      const view = await invoke<{ path: { id: string }[] }>('catalog_view', {
        request: { folder: null, prefix: null, cursor: null, trash: false, sort: 'name', descending: false, source: found },
      });
      setSource(found);
      setPath([{ id: view.path[0].id, name: t('sync.archive') }]);
    }).catch(fail);
  }, [vault, t, fail]);

  const current = path.at(-1)?.id;
  useEffect(() => {
    if (!source || !current) return;
    let live = true;
    setFolders(null);
    void (async () => {
      const found: ArchiveFolder[] = [];
      let cursor: string | null = null;
      do {
        const page: { entries: ArchiveFolder[]; next: string | null } = await invoke('catalog_folders', { request: { source, parent: current, cursor } });
        found.push(...page.entries);
        cursor = page.next;
      } while (cursor && live);
      if (live) setFolders(found);
    })().catch(fail);
    return () => { live = false; };
  }, [source, current, fail]);

  return <Dialog title={t('sync.pick.title')} close={close} actions={<>
    <button className="action" onClick={close}>{t('common.cancel')}</button>
    <button className="action primary" disabled={!current}
      onClick={() => current && choose({ id: current, path: path.slice(1).map((folder) => folder.name) })}>{t('sync.pick.choose')}</button>
  </>}>
    <p className="sync-crumbs">{path.map((folder, index) => <button key={folder.id} type="button" className="link-button"
      onClick={() => setPath(path.slice(0, index + 1))}>{folder.name}{index < path.length - 1 ? ' /' : ''}</button>)}</p>
    <ul className="sync-folders">
      {folders?.map((folder) => <li key={folder.id}><button type="button" onClick={() => setPath([...path, folder])}>
        <Folder aria-hidden="true" /><span>{folder.name}</span><ChevronRight aria-hidden="true" /></button></li>)}
      {folders?.length === 0 && <li className="hint">{t('sync.pick.empty')}</li>}
      {folders === null && !error && <li className="hint"><Loader2 className="spinning" aria-hidden="true" />{t('sync.loading')}</li>}
    </ul>
    <ErrorMessage error={error} />
  </Dialog>;
}

function AddDialog({ vault, close, added }: { vault: string; close: () => void; added: () => void }) {
  const { t } = useI18n();
  const [source, setSource] = useState('');
  const [target, setTarget] = useState<{ id: string; path: string[] } | null>(null);
  const [picking, setPicking] = useState(false);
  const [error, setError] = useState<UserError | null>(null);
  const [adding, setAdding] = useState(false);
  const archivePath = [t('sync.archive'), ...(target ? target.path : source ? [folderName(source)] : [])].join(' / ');

  function browse() {
    void invoke<string | null>('pick_folder', { title: t('sync.add.pickerTitle') }).then((picked) => {
      if (picked) { setSource(picked); setError(null); }
    }, (reason) => setError(toUserError(reason)));
  }
  function add() {
    setAdding(true);
    void invoke<string>('sync_add', { source, target: target?.id ?? null }).then(added, (reason) => {
      setAdding(false);
      setError(toUserError(reason));
    });
  }

  if (picking) return <ArchivePicker vault={vault} close={() => setPicking(false)} choose={(folder) => { setTarget(folder); setPicking(false); }} />;
  return <Dialog title={t('sync.add.title')} close={close} actions={<>
    <button className="action" onClick={close}>{t('common.cancel')}</button>
    <button className="action primary" disabled={!source || adding} onClick={add}>{t('sync.add.confirm')}</button>
  </>}>
    <label>{t('sync.add.source')}
      <span className="sync-field"><input readOnly value={source} placeholder={t('sync.add.none')} />
        <button type="button" className="action" onClick={browse}>{t('sync.add.browse')}</button></span>
    </label>
    <label>{t('sync.add.target')}
      <span className="sync-field"><input readOnly value={archivePath} />
        <button type="button" className="action" onClick={() => setPicking(true)}>{t('sync.add.change')}</button></span>
    </label>
    <p className="hint">{t('sync.add.excluded')}</p>
    <ErrorMessage error={error} />
  </Dialog>;
}

/** The folders and extensions left out of a synced folder; each change is
 * saved as it is made. */
function ExcludeDialog({ folder, close, saved }: { folder: SyncFolder; close: () => void; saved: (exclude: Exclusions) => void }) {
  const { t } = useI18n();
  const [extension, setExtension] = useState('');
  const [error, setError] = useState<UserError | null>(null);
  const [busy, setBusy] = useState(false);
  const { folders, extensions } = folder.exclude;

  function change(work: () => Promise<Exclusions | null>, done?: () => void) {
    setBusy(true);
    setError(null);
    void work()
      .then(async (next) => {
        if (!next) return;
        saved(await invoke<Exclusions>('sync_set_excluded', { id: folder.id, ...next }));
        done?.();
      })
      .catch((reason) => setError(toUserError(reason)))
      .finally(() => setBusy(false));
  }
  const pick = () => change(async () => {
    const picked = await invoke<string | null>('sync_pick_excluded', { id: folder.id, title: t('sync.exclude.pickerTitle') });
    return picked === null ? null : { folders: [...folders, picked], extensions };
  });

  const entries = (values: string[], icon: ReactNode, shown: (value: string) => string, left: (value: string) => Exclusions) =>
    values.length === 0 ? <p className="hint">{t('sync.exclude.none')}</p> : <ul className="sync-excluded">
      {values.map((value) => <li key={value}>{icon}<span className="sync-path" title={shown(value)}>{shown(value)}</span>
        <button type="button" className="icon-button" disabled={busy} aria-label={t('sync.exclude.remove', { name: shown(value) })}
          onClick={() => change(async () => left(value))}><X aria-hidden="true" /></button></li>)}
    </ul>;

  // Closed only between saves: reopened during one, it would send the old list.
  return <Dialog title={t('sync.exclude.title', { name: folderName(folder.source) })} close={() => { if (!busy) close(); }}
    actions={<button className="action primary" disabled={busy} onClick={close}>{t('sync.exclude.done')}</button>}>
    <p className="hint">{t('sync.exclude.note')}</p>
    <h3>{t('sync.exclude.folders')}</h3>
    {entries(folders, <Folder aria-hidden="true" />, shownFolder, (value) => ({ folders: folders.filter((item) => item !== value), extensions }))}
    <div><button type="button" className="action" disabled={busy} onClick={pick}><FolderOpen aria-hidden="true" />{t('sync.exclude.choose')}</button></div>
    <h3>{t('sync.exclude.extensions')}</h3>
    {entries(extensions, <FileType aria-hidden="true" />, shownExtension, (value) => ({ folders, extensions: extensions.filter((item) => item !== value) }))}
    <form className="sync-field" onSubmit={(event) => {
      event.preventDefault();
      // Cleared only if nothing else was typed while it was being saved.
      if (extension.trim()) change(async () => ({ folders, extensions: [...extensions, extension] }),
        () => setExtension((typed) => typed === extension ? '' : typed));
    }}>
      <input value={extension} onChange={(event) => setExtension(event.target.value)} aria-label={t('sync.exclude.extension')}
        placeholder={t('sync.exclude.example')} />
      <button className="action" disabled={busy || !extension.trim()}>{t('sync.exclude.add')}</button>
    </form>
    <ErrorMessage error={error} />
  </Dialog>;
}

function Review({ name, status, confirm, close }: { name: string; status: SyncStatus; confirm: () => void; close: () => void }) {
  const { t } = useI18n();
  const changes = hasChanges(status);
  const [unread, setUnread] = useState(false);
  return <Dialog title={t('sync.review.title', { name })} close={close} actions={<>
    <button className="action" onClick={close}>{changes ? t('common.cancel') : t('common.close')}</button>
    {changes && <button className="action primary" disabled={unread} onClick={confirm}>
      {status.new + status.modified > 0 ? t('sync.review.upload', { count: status.new + status.modified })
        : status.files > 0 ? t('sync.review.relocate', { count: status.files })
          : t('sync.review.create', { count: status.folders })}</button>}
  </>}>
    <p className="sync-summary">{changes
      ? t('sync.review.summary', { new: count.format(status.new), modified: count.format(status.modified), size: size(String(status.bytes)) })
      : t('sync.review.nothing')}</p>
    {status.renamed + status.moved > 0 && <p className="hint">{t('sync.review.relocated', { count: status.renamed + status.moved })}</p>}
    {/* 2. New folders are named beside the files. */}
    {status.files > 0 && status.folders > 0 && <p className="hint">{t('sync.review.folders', { count: status.folders })}</p>}
    {status.unchanged > 0 && <p className="hint">{t('sync.review.unchanged', { count: status.unchanged })}</p>}
    {status.queued > 0 && <p className="hint">{t('sync.review.queued', { count: status.queued })}</p>}
    {status.excluded > 0 && <p className="hint">{t('sync.review.excluded', { count: status.excluded })}</p>}
    {status.held > 0 && <p className="hint">{t('sync.review.held', { count: status.held })}</p>}
    {status.files > 0 && <Rows key={status.preview} skipped={false} total={status.files} label={t('sync.review.list')} failing={setUnread} />}
    {status.skipped > 0 && <details className="sync-skipped">
      <summary>{t('sync.skipped', { count: status.skipped })}</summary>
      <Rows key={status.preview} skipped total={status.skipped} label={t('sync.skippedList')} />
    </details>}
    {status.modified > 0 && <p className="hint">{t('sync.review.modifiedNote')}</p>}
  </Dialog>;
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
              : mine.phase === 'done' ? <span className={mine.skipped > 0 ? 'hint attention' : 'hint'}>{mine.stopped
                ? t('sync.interrupted', { uploaded: count.format(mine.uploaded) })
                : t('sync.done', { uploaded: count.format(mine.uploaded), skipped: count.format(mine.skipped) })}</span>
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
        {mine.phase === 'done' && mine.stopped && mine.skipped === 0 && <div className="sync-panel"><button className="action" onClick={dismiss}>{t('common.close')}</button></div>}
        {mine.phase === 'done' && mine.skipped > 0 && <div className="sync-panel">
          <Rows key={mine.preview} skipped total={mine.skipped} label={t('sync.skippedList')} />
          <div><button className="action" onClick={dismiss}>{t('common.close')}</button></div>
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
    {adding && <AddDialog vault={vault} close={() => setAdding(false)} added={() => { setAdding(false); reload(); }} />}
    {status.phase === 'ready' && !status.automatic && current && <Review name={name} status={status} confirm={confirm} close={dismiss} />}
  </>;
}
