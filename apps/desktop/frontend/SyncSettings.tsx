// Synced folders (#96), a section of Settings: folders of this PC copied into
// the open archive when the user asks, after seeing what changes.
import { invoke } from '@tauri-apps/api/core';
import { AlertTriangle, ChevronRight, FileText, Folder, FolderSync, Loader2, Plus } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { size } from './Explorer';
import { fileIcon } from './fileIcons';
import { dateFormat, numberFormat, useI18n } from './i18n';
import { ErrorMessage, toUserError, type UserError } from './i18n/errors';
import { offline, type Live } from './live';
import { More } from './Overflow';
import { folderName, hasChanges, idle, needsRows, reason, visibleRows, working, type SyncFolder, type SyncRow, type SyncStatus } from './sync';

const count = numberFormat({ maximumFractionDigits: 0 });
const day = dateFormat({ day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit' });
const ROW = 32;
/** A file left out takes two lines: its path, and why. */
const SKIPPED_ROW = 44;
const HEIGHT = 240;
const BLOCK = 100;

/** The files confirmed out of those of the preview, for the bar. */
const percent = (status: SyncStatus) => Math.round(100 * status.uploaded / Math.max(1, status.files));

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
            <span className="hint">{t(`sync.changes.${row.kind === 'modified' ? 'modified' : row.kind === 'trashed' ? 'trashed' : 'new'}`)}</span>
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

function Review({ name, status, confirm, close }: { name: string; status: SyncStatus; confirm: () => void; close: () => void }) {
  const { t } = useI18n();
  const changes = hasChanges(status);
  const [unread, setUnread] = useState(false);
  return <Dialog title={t('sync.review.title', { name })} close={close} actions={<>
    <button className="action" onClick={close}>{changes ? t('common.cancel') : t('common.close')}</button>
    {changes && <button className="action primary" disabled={unread} onClick={confirm}>
      {status.files > 0 ? t('sync.review.upload', { count: status.files }) : t('sync.review.create', { count: status.folders })}</button>}
  </>}>
    <p className="sync-summary">{changes
      ? t('sync.review.summary', { new: count.format(status.new), modified: count.format(status.modified), size: size(String(status.bytes)) })
      : t('sync.review.nothing')}</p>
    {/* 2. New folders are named beside the files. */}
    {status.files > 0 && status.folders > 0 && <p className="hint">{t('sync.review.folders', { count: status.folders })}</p>}
    {status.unchanged > 0 && <p className="hint">{t('sync.review.unchanged', { count: status.unchanged })}</p>}
    {status.queued > 0 && <p className="hint">{t('sync.review.queued', { count: status.queued })}</p>}
    {status.files > 0 && <Rows key={status.preview} skipped={false} total={status.files} label={t('sync.review.list')} failing={setUnread} />}
    {status.skipped > 0 && <details className="sync-skipped">
      <summary>{t('sync.skipped', { count: status.skipped })}</summary>
      <Rows key={status.preview} skipped total={status.skipped} label={t('sync.skippedList')} />
    </details>}
    {status.modified > 0 && <p className="hint">{t('sync.review.modifiedNote')}</p>}
  </Dialog>;
}

export function SyncSettings({ live, vault }: { live: Live; vault: string }) {
  const { t } = useI18n();
  const [folders, setFolders] = useState<SyncFolder[] | null>(null);
  const [status, setStatus] = useState<SyncStatus>(idle);
  const [error, setError] = useState<UserError | null>(null);
  const [adding, setAdding] = useState(false);
  const writable = !!live.status?.snapshot?.write_authorized;
  const unavailable = !writable || offline(live);

  const fail = useCallback((reason: unknown) => setError(toUserError(reason)), []);
  const reload = useCallback(() => {
    void invoke<SyncFolder[]>('sync_list').then(setFolders, fail);
  }, [fail]);
  const ask = useCallback(() => {
    void invoke<SyncStatus>('sync_status').then(setStatus, fail);
  }, [fail]);

  // A sync may be running already: it goes on outside this page.
  useEffect(() => {
    if (!writable) return;
    reload();
    ask();
  }, [writable, vault, live.catalogGeneration, reload, ask]);
  useEffect(() => {
    if (!working(status.phase)) return;
    const timer = window.setInterval(ask, 700);
    return () => window.clearInterval(timer);
  }, [status.phase, ask]);
  useEffect(() => {
    if (status.phase === 'done') reload();
  }, [status.phase, reload]);

  function start(id: string) {
    setError(null);
    void invoke('sync_scan', { id }).then(ask, fail);
  }
  function dismiss() {
    void invoke('sync_dismiss').then(ask, fail);
  }
  function confirm() {
    void invoke('sync_apply', { preview: status.preview }).then(ask, (reason) => { fail(reason); dismiss(); });
  }

  if (!writable) return <p className="hint">{t('sync.readOnly')}</p>;
  const current = folders?.find((folder) => folder.id === status.folder);
  const name = current ? folderName(current.source) : '';
  return <>
    <p className="hint settings-scope">{t('sync.intro')}</p>
    <ErrorMessage error={error} />
    {folders?.length === 0 && <section className="settings-card">
      <h2><FolderSync aria-hidden="true" />{t('sync.empty.title')}</h2>
      <p className="hint">{t('sync.empty.text')}</p>
      <div><button className="action primary" onClick={() => setAdding(true)}><Plus aria-hidden="true" />{t('sync.addFolder')}</button></div>
    </section>}
    {folders?.map((folder) => {
      const mine = status.folder === folder.id ? status : idle;
      const title = folderName(folder.source);
      return <section key={folder.id} className="settings-card">
        <div className="settings-switch-head">
          <h2><Folder aria-hidden="true" />{title}</h2>
          {working(mine.phase)
            ? <button className="action" onClick={() => void invoke('sync_stop').then(ask, fail)}>{t('sync.stop')}</button>
            : <button className="action primary" disabled={unavailable || working(status.phase) || folder.target === null} onClick={() => start(folder.id)}>{t('sync.now')}</button>}
          <More label={t('sync.more', { name: title })} items={(done) => <>
            <button type="button" role="menuitem" onClick={() => { done(); void invoke('sync_open', { id: folder.id }).catch(fail); }}>{t('sync.openFolder')}</button>
            <button type="button" role="menuitem" disabled={working(mine.phase)} onClick={() => { done(); void invoke('sync_remove', { id: folder.id }).then(reload, fail); }}>{t('sync.remove')}</button>
          </>} />
        </div>
        <p className="hint sync-route">{folder.source} → {folder.target === null ? t('sync.targetMissing') : [t('sync.archive'), ...folder.target].join(' / ')}</p>
        {mine.phase === 'scanning' ? <p className="hint sync-state" role="status"><Loader2 className="spinning" aria-hidden="true" />{t('sync.checking', { count: mine.seen })}</p>
          : mine.phase === 'applying' ? <>
            <div className="progress-track" role="progressbar" aria-label={t('sync.progressLabel', { name: title })}
              aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent(mine)}>
              <div className="progress-fill" style={{ width: `${percent(mine)}%` }} />
            </div>
            <p className="hint" role="status">{t('sync.progress', { done: count.format(mine.uploaded), total: count.format(mine.files) })}</p>
          </>
          : mine.phase === 'failed' ? <ErrorMessage error={mine.error as UserError | null} />
          : <p className={mine.phase === 'done' && mine.skipped > 0 ? 'hint attention' : 'hint'}>
            {mine.phase === 'done' && mine.stopped ? t('sync.interrupted', { uploaded: count.format(mine.uploaded) })
              : mine.phase === 'done' ? t('sync.done', { uploaded: count.format(mine.uploaded), skipped: count.format(mine.skipped) })
              : folder.finished_at ? t('sync.last', { date: day.format(new Date(folder.finished_at)) }) : t('sync.never')}</p>}
        {mine.phase === 'done' && mine.stopped && mine.skipped === 0 && <div><button className="action" onClick={dismiss}>{t('common.close')}</button></div>}
        {mine.phase === 'done' && mine.skipped > 0 && <>
          <Rows key={mine.preview} skipped total={mine.skipped} label={t('sync.skippedList')} />
          <div><button className="action" onClick={dismiss}>{t('common.close')}</button></div>
        </>}
      </section>;
    })}
    {!!folders?.length && <div><button className="action" onClick={() => setAdding(true)}><Plus aria-hidden="true" />{t('sync.addFolder')}</button></div>}
    {folders === null && !error && <p className="hint"><FileText aria-hidden="true" />{t('sync.loading')}</p>}
    {adding && <AddDialog vault={vault} close={() => setAdding(false)} added={() => { setAdding(false); reload(); }} />}
    {status.phase === 'ready' && current && <Review name={name} status={status} confirm={confirm} close={dismiss} />}
  </>;
}
