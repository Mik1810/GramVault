import { invoke } from '@tauri-apps/api/core';
import { Download, ExternalLink, FolderPlus, PencilLine, RotateCcw, Trash2, X, XCircle } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState, type FormEvent, type MutableRefObject } from 'react';
import type { Entry, Folder } from './demo';
import { checkRows, type CheckEnd, type CheckStatus } from './archiveChecks';
import { startDownloads } from './downloads';
import { exportStopped, readExport, type ExportResult } from './exportResult';
import { CheckReport, checkProblems, type Check } from './CheckReport';
import { Commands } from './Overflow';
import { UploadMenu } from './UploadMenu';
import { folderName } from './Explorer';
import { numberFormat, t } from './i18n';
import { ErrorDetails, errorText } from './i18n/errors';
import { en } from './i18n/locales/en';
import { blocking, commandLabel, offline, openCommand, openVault, purgeRemote, type Command, type Finished, type Live, type Transfer } from './live';
import { queuedElsewhere } from './importProgress';
import { finished, line } from './progressText';
import { ReadingToast } from './ReadingUpload';
import { cancelledImport } from './reading';
import { NoticeToast } from './NoticeToast';
import { useNotices, type Notices } from './notices';
import { useDelayed } from './Setup';
import { shownOutcome } from './toastScope';
import { reasonText } from './LeftOutDialog';
import { UpdateNotice } from './UpdateNotice';

/** What the download queue keeps of a file entry. */
export function downloadItem(entry: Entry) {
  return { id: entry.id, name: entry.name, bytes: entry.kind === 'file' && entry.bytes !== null ? Number(entry.bytes) : null };
}

type Kind = 'folder';

const fields: Record<Kind, () => { label: string; placeholder: string; submit: string }> = {
  folder: () => ({ label: t('commands.newFolderLabel'), placeholder: t('commands.newFolder'), submit: t('commands.create') }),
};

/** Commands whose progress is a transfer bar. */
const transfers = new Set(['import_folder', 'download_file', 'open_file', 'export_vault', 'drain_uploads']);

const edits = new Set(['retry_operation', 'cancel_operation', 'import_folder', 'import_paths', 'cancel_import', 'download_file', 'queue_downloads', 'cancel_download', 'create_folder', 'rename', 'move', 'trash', 'purge', 'restore', 'export_vault', 'cancel_export', 'open_file', 'background_drain', 'startup_check', 'reconnect_check', 'channel_recheck', 'realign_vault', 'apply_left_out', 'archive_check_done', 'saved_import']);

/** The automatic channel checks: after opening and after a reconnection. */
const channelChecks = new Set(['startup_check', 'reconnect_check', 'channel_recheck']);

/** Why a dropped item was skipped, in the current language; an unknown code stays as it is. */
function skipReason(reason: string): string {
  return reason in en.skipped ? t(`skipped.${reason as keyof typeof en.skipped}`) : reason;
}

/** Why a queued operation failed, in the current language. */
export function failureReason(reason: string | null): string {
  if (!reason) return t('toast.unknownReason');
  return reason in en.failures ? t(`failures.${reason as keyof typeof en.failures}`) : reason;
}

/** Why a file of the Saved Messages was not imported, in the current language. */
export function savedReason(reason: string | null): string {
  return reason && reason in en.saved.reasons ? t(`saved.reasons.${reason as keyof typeof en.saved.reasons}`) : failureReason(reason);
}

/** The kind of a queued operation, in the current language. */
export function operationKind(kind: string): string {
  return kind in en.operations ? t(`operations.${kind as keyof typeof en.operations}`) : kind;
}

/** "Name: reason" for one item, quoted in the language's way. */
function itemReason(name: string | null, reason: string): string {
  return t('toast.itemReason', { name: name ? t('common.quoted', { name }) : t('toast.item'), reason });
}

type Skipped = { name: string | null; reason: string };

/** What is wrong with an export that is not complete. */
export function exportProblem({ unsound, folders, names }: ExportResult): string {
  const list = names.join(', ');
  const count = unsound || folders;
  return t(unsound ? 'toast.exportIncomplete' : 'toast.exportFolders', { count, names: count > names.length ? t(unsound ? 'toast.exportMore' : 'toast.exportMoreFolders', { names: list, count: count - names.length }) : list });
}

/** One line for the outcome of the last command, in the user's words. */
function outcome(item: Finished): string {
  const title = commandLabel(item.command);
  if (!item.ok) return t('toast.failed', { title, error: errorText(item.error) });
  const result = (item.result ?? {}) as { name?: string; saved?: string; files?: number; folders?: number; skipped?: Skipped[] };
  switch (item.command) {
    case 'realign_vault': {
      const left = (item.result as { left_out?: number } | null)?.left_out ?? 0;
      return t('toast.realigned', { count: left });
    }
    case 'apply_left_out': {
      const put = (item.result ?? {}) as { applied?: number; failed?: { reason: string }[] };
      if (put.failed?.length) return t('leftOut.partial', { done: put.applied ?? 0, refused: put.failed.map((entry) => reasonText(entry.reason)).join(' - ') });
      return t('leftOut.applied', { count: put.applied ?? 0 });
    }
    case 'queue_downloads': return t('toast.downloadsQueued');
    case 'cancel_download': return t((item.result as { cancelled?: boolean } | null)?.cancelled === false ? 'toast.downloadEnded' : 'toast.downloadCancelled');
    case 'retry_operation': return t('toast.requeued');
    case 'cancel_operation': {
      const outcome = (item.result as { outcome?: string } | null)?.outcome;
      return outcome === 'cancelled' ? t('toast.cancelled')
        : outcome === 'pending_reconciliation' ? t('toast.cancelPending')
          : outcome === 'already_complete' ? t('toast.cancelTooLate')
            : t('toast.cancelDone');
    }
    case 'download_file': {
      const reused = (item.result as { reused?: boolean } | null)?.reused;
      const name = result.saved ?? result.name ?? t('toast.file');
      return reused ? t('toast.downloadReused', { name }) : t('toast.downloaded', { name });
    }
    case 'open_file': {
      const reused = (item.result as { reused?: boolean } | null)?.reused;
      const name = result.name ?? t('toast.file');
      return reused ? t('toast.openedReused', { name }) : t('toast.opened', { name });
    }
    case 'import_paths': {
      const cancelled = cancelledImport(item.result);
      if (cancelled) return t(`reading.ends.${cancelled.end}`, { count: cancelled.files });
      const files = result.files ? t('toast.files', { count: result.files }) : '';
      const folders = result.folders ? t('toast.folders', { count: result.folders }) : '';
      const items = files && folders ? t('toast.both', { files, folders }) : files || folders;
      const skipped = (result.skipped ?? []).map((entry) => itemReason(entry.name, skipReason(entry.reason))).join(' - ');
      if (!items && skipped) return t('toast.notUploaded', { skipped });
      return [t('toast.queuedUpload', { items }), skipped ? t('toast.skippedList', { list: skipped }) : ''].filter(Boolean).join(' ');
    }
    case 'cancel_export': return t((item.result as { cancelled?: boolean } | null)?.cancelled === false ? 'toast.exportEnded' : 'toast.exportCancelled');
    case 'export_vault': {
      const { error } = (item.result ?? {}) as { error?: Finished['error'] };
      if (error) return t('toast.failed', { title, error: errorText(error) });
      const stopped = exportStopped(item.result);
      if (stopped) return t(stopped === 'cancelled' ? 'toast.exportCancelled' : 'toast.exportInterrupted');
      const exported = readExport(item.result);
      return exported.complete ? t('toast.exportDone', { count: exported.files }) : exportProblem(exported);
    }
    case 'background_drain': {
      const drained = result as { all_confirmed?: boolean; failed?: number };
      if (drained.all_confirmed) return t('toast.allConfirmed');
      return drained.failed ? t('toast.queueDone', { count: drained.failed }) : t('toast.completed', { title });
    }
    case 'startup_check': case 'reconnect_check': {
      const check = (item.result ?? {}) as Check;
      const problems = checkProblems(item.result).join(' - ');
      const after = item.command === 'reconnect_check';
      const line = problems ? t(after ? 'toast.checkProblemsAfter' : 'toast.checkProblems', { problems }) : t(after ? 'toast.checkOkAfter' : 'toast.checkOk');
      return [line, check.replay_applied ? t('toast.applied', { count: check.replay_applied }) : ''].filter(Boolean).join(' ');
    }
    case 'channel_recheck': {
      // Shown only when something is new: a block, lost access or changes applied.
      const check = (item.result ?? {}) as Check;
      const problems = checkProblems(item.result).join(' - ');
      const applied = check.replay_applied ? t('toast.applied', { count: check.replay_applied }) : '';
      return [problems ? t('toast.checkProblems', { problems }) : '', applied].filter(Boolean).join(' ') || t('toast.checkOk');
    }
    case 'archive_check_done': {
      // Only one that failed, or an automatic one that found something.
      const { error } = item.result as CheckEnd;
      if (error) return t('toast.failed', { title, error: errorText(error) });
      const [list, presence] = checkRows(item.result as CheckStatus, null);
      const found = [list.problems.length ? t('settings.checks.listProblems', { count: list.problems.length }) : '',
        presence.bad.count ? t('settings.checks.missing', { count: presence.bad.count }) : ''].filter(Boolean).join(', ');
      return t('toast.archiveCheck', { found });
    }
    case 'saved_import': {
      const { imported = 0, failed = [] } = item.result as { imported?: number; failed?: { name: string; reason: string }[] };
      const refused = failed.map((entry) => itemReason(entry.name, savedReason(entry.reason))).join(' - ');
      return [imported || !refused ? t('saved.done', { count: imported }) : '', refused ? t('saved.refused', { refused }) : ''].filter(Boolean).join(' ');
    }
    case 'purge': {
      const count = (item.result as { purged?: number } | null)?.purged ?? 0;
      return t('toast.purging', { count });
    }
    case 'move': case 'trash': case 'restore': {
      // A selection: some elements may be refused while the others go ahead.
      const batch = item.result as { done?: number; failed?: { name: string | null; reason: string }[] } | null;
      if (batch?.failed?.length) {
        const refused = batch.failed.map((entry) => itemReason(entry.name, failureReason(entry.reason))).join(' - ');
        return t('toast.partial', { title, done: batch.done ?? 0, refused });
      }
      if (batch?.done && batch.done > 1) return t('toast.queuedMany', { title, count: batch.done });
      return t('toast.queuedOne', { title });
    }
    case 'create_folder': case 'rename':
      return t('toast.queuedOne', { title });
    default: return t('toast.confirmed', { title });
  }
}

const mega = numberFormat({ maximumFractionDigits: 1 });

export function megabytes(bytes: number) {
  return bytes >= 1e9 ? `${mega.format(bytes / 1e9)} GB` : `${mega.format(bytes / 1e6)} MB`;
}

export function remaining(seconds: number) {
  if (!Number.isFinite(seconds) || seconds <= 0) return '';
  if (seconds < 60) return t('progress.about', { time: `${Math.max(1, Math.round(seconds))} s` });
  if (seconds < 3600) return t('progress.about', { time: `${Math.round(seconds / 60)} min` });
  return t('progress.about', { time: `${mega.format(seconds / 3600)} h` });
}

/**
 * One continuous bar per command. Only the direction that matters to the
 * user is shown (an upload's verification read is hidden), and between two
 * reports the last value stays on screen instead of flickering.
 */
function Progress({ transfer, busy }: { transfer: Transfer | null; busy: string }) {
  const wanted = busy === 'download_file' || busy === 'open_file' || busy === 'export_vault' ? 'download' : 'upload';
  const sticky = useRef<{ busy: string; transfer: Transfer | null; samples: { at: number; done: number }[] }>({ busy, transfer: null, samples: [] });
  if (sticky.current.busy !== busy) sticky.current = { busy, transfer: null, samples: [] };
  const now = performance.now();
  const fresh = transfer && transfer.direction === wanted ? transfer : null;
  if (fresh) {
    const list = sticky.current.samples;
    // The pause between two parts says nothing about the speed of the next.
    if (list.length && fresh.waiting) list.length = 0;
    if (list.length && fresh.done < list[list.length - 1].done) list.length = 0;
    list.push({ at: now, done: fresh.done });
    while (list.length > 2 && now - list[0].at > 8000) list.shift();
    sticky.current.transfer = fresh;
  }
  const shown = sticky.current.transfer;
  const first = sticky.current.samples[0];
  const rate = fresh && first && now - first.at > 1000 ? (fresh.done - first.done) / ((now - first.at) / 1000) : 0;
  const percent = shown && shown.total > 0 ? Math.min(100, Math.floor((shown.done / shown.total) * 100)) : null;
  const finishing = shown !== null && finished(wanted, fresh);
  const eta = fresh && rate > 0 ? remaining((fresh.total - fresh.done) / rate) : '';
  const title = wanted === 'upload' ? t('progress.upload') : busy === 'open_file' ? t('progress.open') : t('progress.download');
  return <div className="progress">
    <div className="progress-head">
      <strong>{title}</strong>
      <span>{percent !== null ? `${finishing ? 100 : percent}%` : ''}</span>
    </div>
    <div className="progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
      <div className={`progress-fill${percent === null ? ' indeterminate' : ''}`} style={percent === null ? undefined : { width: `${finishing ? 100 : percent}%` }} />
    </div>
    <p className="hint">{!shown ? (wanted === 'upload' ? t('progress.preparing') : t('progress.starting'))
      : finishing ? t(wanted === 'upload' ? 'progress.finishing' : 'progress.saving', { size: megabytes(shown.total) })
        : line('', [rate > 0 ? t('progress.ofAt', { done: megabytes(shown.done), total: megabytes(shown.total), rate: megabytes(rate) })
          : t('progress.of', { done: megabytes(shown.done), total: megabytes(shown.total) })], eta)}</p>
  </div>;
}
type Failure = { name: string | null; kind: string; reason: string | null };


/** Queued operations that failed: kept on screen until closed. */
function Failures({ live, notices }: { live: Live; notices: Notices }) {
  const report = live.results.find((item) => item.command === 'queue_failed');
  if (!report || notices.closed.includes(report)) return null;
  const failed = ((report.result ?? {}) as { failed?: Failure[] }).failed ?? [];
  if (!failed.length) return null;
  return <div className="toast failed" role="alert">
    <div className="failure-list">
      <strong>{t('toast.failuresTitle', { count: failed.length })}</strong>
      <ul>{failed.slice(0, 4).map((item, index) => <li key={index}>
        {t('toast.failureLine', { kind: operationKind(item.kind), name: t('common.quoted', { name: item.name ?? t('toast.element') }), reason: failureReason(item.reason) })}
      </li>)}</ul>
      {failed.length > 4 && <p className="hint">{t('toast.moreFailures', { count: failed.length - 4 })}</p>}
    </div>
    <button className="toast-close" aria-label={t('toast.close')} title={t('toast.close')} onClick={() => notices.close(report)}><X aria-hidden="true" /></button>
  </div>;
}

/** How long the queue has work before it is told. */
const QUEUE_TOLD_AFTER = 2000;

/**
 * Offline notice, pending work and the last outcome, as a small toast. In
 * Transfers the progress is already `listed` in the page.
 */
function MainToast({ live, notices, quiet, listed }: { live: Live; notices: Notices; quiet?: boolean; listed?: boolean }) {
  // Only edits and transfers are shown: reading the channel list, the cache
  // usage or the status is too short to deserve a notice.
  const running = live.status?.snapshot?.busy ?? null;
  const busy = running && (edits.has(running) || transfers.has(running)) ? running : null;
  const now = live.status?.snapshot?.task ?? null;
  // An upload being read has its own box, or its row in Transfers.
  const reading = (live.status?.snapshot?.reading?.length ?? 0) > 0;
  const task = (listed && now === 'download_file') || now === 'import_paths' ? null : now;
  // Small edits go through the queue in a moment: only one that takes longer
  // is told of, or the notice would flash at each.
  const queue = listed || reading ? 0 : queuedElsewhere(live.status?.snapshot);
  const unfinished = live.status?.snapshot?.interrupted_jobs ?? 0;
  const lasting = useDelayed(queue + unfinished > 0, QUEUE_TOLD_AFTER);
  const pending = lasting ? queue : 0;
  const jobs = lasting ? unfinished : 0;
  // Only outcomes of the archive open now (UI-04): a notice of the previous
  // archive leaves when another one opens.
  // That an upload is being cancelled is told by its box.
  const last = shownOutcome(live.results.filter((item) => item.command !== 'cancel_import' || !item.ok), edits, notices.scope);
  const { close } = notices;
  const hidden = last && notices.closed.includes(last) ? last : null;
  // A failed background step must not hide behind the queue message.
  const queueFailed = last?.command === 'background_drain' && !last.ok && last !== hidden;
  const message = offline(live) ? t('toast.offline')
    : queueFailed ? t('toast.queueStuck', { error: errorText(last?.error) })
    : busy ? t('toast.running', { title: commandLabel(busy) })
      : live.notice ?? (!quiet && !listed && (pending > 0 || jobs > 0) ? t('toast.pending', { count: pending + jobs })
        : last && last !== hidden ? outcome(last) : null);
  const transfer = live.status?.transfer ?? null;
  // A success notice leaves by itself after 5 s, fading out downwards.
  // Failures and skipped items stay until closed.
  const partial = (last?.result ?? {}) as { skipped?: unknown[]; failed?: unknown };
  // Problems stay on screen until closed, like skipped items.
  const skipped = (partial.skipped?.length ?? 0) + (Array.isArray(partial.failed) && last?.command !== 'background_drain' ? partial.failed.length : 0)
    + (last && channelChecks.has(last.command) ? checkProblems(last.result).length : 0);
  const unsound = !!last && last.ok && last.command === 'export_vault' && !exportStopped(last.result) && !readExport(last.result).complete;
  const fades = !!last && last.ok && !skipped && !unsound && !busy && !task && !live.notice && message === outcome(last);
  const [fading, setFading] = useState<Finished | null>(null);
  useEffect(() => {
    if (!fades || !last) return;
    const fade = window.setTimeout(() => setFading(last), 5000);
    const hide = window.setTimeout(() => close(last), 5400);
    return () => { window.clearTimeout(fade); window.clearTimeout(hide); };
  }, [fades, last, close]);
  // The bar is for transfers only.
  if (busy && transfers.has(busy) && !offline(live) && !live.notice) return <div className="toast" role="status" aria-live="polite">
    <Progress transfer={transfer} busy={busy} />
  </div>;
  // A download or open runs in the background: its bar, commands stay usable.
  if (!busy && task && !offline(live) && !live.notice) return <div className="toast" role="status" aria-live="polite">
    <Progress transfer={transfer} busy={task} />
  </div>;
  // Queued uploads run in the background: same bar, no command in front.
  if (!busy && !offline(live) && !live.notice && pending > 0 && transfer?.direction === 'upload') {
    return <div className="toast" role="status" aria-live="polite"><Progress transfer={transfer} busy="background" /></div>;
  }
  if (!message) return null;
  // A drop where nothing could be queued is a failure too, not a notice; so
  // is a selection edit where some elements were refused.
  const queued = (last?.result ?? {}) as { files?: number; folders?: number; failed?: unknown };
  const nothingQueued = (last?.command === 'import_paths' && last.ok && skipped > 0 && !queued.files && !queued.folders)
    || (!!last?.ok && Array.isArray(queued.failed) && queued.failed.length > 0 && last.command !== 'background_drain')
    || (!!last && channelChecks.has(last.command) && last.ok && checkProblems(last.result).length > 0);
  const failed = offline(live) || (!busy && !live.notice && last && (!last.ok || nothingQueued || unsound) && last !== hidden);
  // A check that found problems carries its full report, opened on request.
  const report = !!last && last.ok && channelChecks.has(last.command) && message === outcome(last) && checkProblems(last.result).length > 0;
  // A failed command keeps its technical detail one click away.
  const failure = !!last && !last.ok && (queueFailed || message === outcome(last)) ? last.error : null;
  return <div className={`toast${failed ? ' failed' : ''}${fading === last && fades ? ' fading' : ''}${report || failure ? ' with-report' : ''}`} role="status" aria-live="polite">
    {report ? <div className="toast-report"><span>{message}</span><details><summary>{t('toast.report')}</summary><CheckReport result={last.result} /></details></div>
      : failure ? <div className="toast-report"><span>{message}</span><ErrorDetails error={failure} /></div>
        : <span>{message}</span>}
    {!busy && last && message === outcome(last) && <button className="toast-close" aria-label={t('toast.close')} title={t('toast.close')} onClick={() => close(last)}><X aria-hidden="true" /></button>}
  </div>;
}

/** Notices stacked at the bottom right: new versions on top, failures, progress below. */
function Status({ live, quiet, listed }: { live: Live; quiet?: boolean; listed?: boolean }) {
  const downloadNotice = live.downloadNotice;
  const own = useNotices(openVault(live.status), live.results);
  const notices = live.notices ?? own;
  return <div className="toasts">
    <UpdateNotice status={live.status} />
    <Failures live={live} notices={notices} />
    {downloadNotice && <NoticeToast {...downloadNotice} close={live.dismissDownloadNotice} />}
    {!listed && live.status?.snapshot?.reading?.map((one) => <ReadingToast key={one.id} one={one} live={live} />)}
    <MainToast live={live} notices={notices} quiet={quiet} listed={listed} />
  </div>;
}
/**
 * Explorer commands on the open vault. The target folder or file is captured
 * when the command is sent, so navigating afterwards never changes it. Edits
 * are queued and confirmed on the channel in the background.
 */
/** What the right-click menu asks the command bar to do. */
export type EditActions = { newFolder: () => void; upload: (folders: boolean) => void };
/** What the right-click menu asks the trash bar to do (each asks first). */
export type TrashActions = { purging: boolean; purge: (entries: Entry[]) => void; empty: () => void };

export function EditBar({ live, folder, selected, many = [], rename, actions, quiet, listed, fromSaved, fromChats }: {
  /** Opens the files of the Saved Messages. */
  fromSaved?: () => void;
  fromChats?: () => void;
  /** An automatic sync queued what waits: it is marked elsewhere, not announced. */
  quiet?: boolean; listed?: boolean; live: Live; folder: Folder; selected: Entry | undefined; many?: Entry[]; rename: (id: string) => void; actions?: MutableRefObject<EditActions | null> }) {
  // Commands act on the whole selection; rename and open need exactly one.
  const targets = many.length ? many : selected ? [selected] : [];
  const single = targets.length === 1 ? targets[0] : undefined;
  const files = targets.filter((entry) => entry.kind === 'file');
  const [kind, setKind] = useState<Kind | null>(null);
  const [value, setValue] = useState('');
  // Offline counts as busy for edits: nothing would be confirmed.
  const busy = blocking(live);

  function open(next: Kind) {
    setKind((current) => current === next ? null : next);
    setValue('');
  }

  useLayoutEffect(() => {
    if (!actions) return;
    actions.current = {
      newFolder: () => { setKind('folder'); setValue(''); },
      upload: (folders) => void upload(folders),
    };
    return () => { actions.current = null; };
  });

  /** Like Explorer: the name becomes editable in its row. */
  function startRename() {
    if (!single) return;
    setKind(null);
    rename(single.id);
  }

  function command(): Command | null {
    const text = value.trim();
    if (!text) return null;
    switch (kind) {
      case 'folder': return { command: 'create_folder', parent: folder.id, name: text };
      default: return null;
    }
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    const next = command();
    if (next) void live.send(next).then((queued) => { if (queued) { setKind(null); setValue(''); } });
  }

  /** Windows' picker; the target folder is the one shown when it opened. */
  async function upload(folders: boolean) {
    const parent = folder.id;
    setKind(null);
    const paths = await invoke<string[]>('pick_upload', { folders, title: t(folders ? 'pickers.uploadFolders' : 'pickers.uploadFiles') }).catch(() => []);
    if (paths.length) void live.send({ command: 'import_paths', paths, parent });
  }

  /** Straight to the trash, like Windows: Ripristina brings it back. */
  function trash() {
    if (!targets.length) return;
    setKind(null);
    void live.send({ command: 'trash', nodes: targets.map((entry) => entry.id) });
  }

  /** Several files download one after the other, each verified. */
  function download() {
    if (!files.length) return;
    void startDownloads(live, files.map(downloadItem));
  }

  // F2 and Delete act on the file selection only while the list has focus.
  useEffect(() => {
    function key(event: KeyboardEvent) {
      if (event.key === 'Escape') { setKind(null); return; }
      if (busy || !targets.length || event.repeat || event.defaultPrevented || event.isComposing
        || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey
        || !(event.target instanceof HTMLElement)
        || !event.target.matches('button.entry-name, [data-file-list]')) return;
      if (event.key === 'F2') { event.preventDefault(); startRename(); }
      else if (event.key === 'Delete') { event.preventDefault(); trash(); }
    }
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });

  const field = kind ? fields[kind]() : null;
  const file = single?.kind === 'file' ? single : undefined;
  return <>
    <Commands label={t('commands.label')}>
      <button className="command" disabled={!!busy} aria-pressed={kind === 'folder'} onClick={() => open('folder')}><FolderPlus aria-hidden="true" />{t('commands.newFolder')}</button>
      <UploadMenu disabled={!!busy} files={() => void upload(false)} folder={() => void upload(true)} saved={fromSaved} chats={fromChats} />
      <span className="separator" />
      <button className="command" disabled={!!busy || !files.length} onClick={download}
        title={files.length > 1 ? t('commands.downloadMany', { count: files.length }) : undefined}><Download aria-hidden="true" />{t('commands.download')}</button>
      <button className="command" disabled={!!busy || !file} onClick={() => file && void live.send(openCommand(file.id))}
        title={t('commands.openTip')}><ExternalLink aria-hidden="true" />{t('commands.open')}</button>
      <span className="separator" />
      <button className="command icon-only" disabled={!!busy || !single} onClick={startRename} data-tip={t('commands.renameTip')}><PencilLine aria-hidden="true" /><span className="sr-only">{t('commands.rename')}</span></button>
      <button className="command icon-only" disabled={!!busy || !targets.length} onClick={trash} data-tip={t('commands.deleteTip')}><Trash2 aria-hidden="true" /><span className="sr-only">{t('commands.delete')}</span></button>
    </Commands>
    {field && <form className="flyout" onSubmit={submit}>
      <label>{field.label}
        <input value={value} onChange={(event) => setValue(event.target.value)} placeholder={field.placeholder} spellCheck={false} maxLength={1024} autoFocus />
      </label>
      {kind === 'folder' && <p className="hint">{t('commands.inside', { folder: t('common.quoted', { name: folderName(folder) }) })}</p>}
      <div className="actions">
        <button className="action primary" disabled={!!busy || !value.trim()}>{field.submit}</button>
        <button type="button" className="action" onClick={() => setKind(null)}>{t('common.cancel')}</button>
      </div>
    </form>}
    <Status live={live} quiet={quiet} listed={listed} />
  </>;
}

/** Trash view: restores the selected entry to its original folder and name. */
export function TrashBar({ live, selected, many = [], empty, actions, quiet, listed }: { quiet?: boolean; listed?: boolean; live: Live; selected: Entry | undefined; many?: Entry[]; empty: boolean; actions?: MutableRefObject<TrashActions | null> }) {
  const busy = blocking(live);
  const targets = many.length ? many : selected ? [selected] : [];
  // Permanent deletion cannot be undone: it always asks first.
  const [confirm, setConfirm] = useState<{ nodes: string[] | null; name: string | null; folder: boolean } | null>(null);
  const purge = useRef<HTMLButtonElement>(null);
  const emptyTrash = useRef<HTMLButtonElement>(null);
  const focusOnClose = useRef<'selected' | 'all' | null>(null);
  const ask = (chosen: Entry[] | null) => setConfirm(chosen
    ? {
      nodes: chosen.map((entry) => entry.id),
      name: chosen.length === 1 ? chosen[0].name : t('trash.selectedItems', { count: chosen.length }),
      folder: chosen.some((entry) => entry.kind === 'folder'),
    }
    : { nodes: null, name: null, folder: false });
  // Permanent deletion exists only to free space on Telegram: without the
  // setting the trash keeps everything restorable and offers only Ripristina.
  const purging = purgeRemote();
  useLayoutEffect(() => {
    if (!actions) return;
    actions.current = { purging, purge: (entries) => ask(entries), empty: () => ask(null) };
    return () => { actions.current = null; };
  });
  function dismiss() {
    focusOnClose.current = confirm?.nodes ? 'selected' : 'all';
    setConfirm(null);
  }
  useLayoutEffect(() => {
    if ((confirm && purging) || !focusOnClose.current) return;
    const opener = focusOnClose.current === 'selected' ? purge.current : emptyTrash.current;
    focusOnClose.current = null;
    const commands = (opener ?? purge.current ?? emptyTrash.current)?.closest('.commands-box');
    const target = opener?.matches(':not(:disabled):not([data-overflow])') ? opener
      : commands?.querySelector<HTMLButtonElement>('.more-button') ?? commands?.querySelector<HTMLButtonElement>('button:not(:disabled):not([data-overflow])');
    target?.focus();
  }, [confirm, purging]);
  // One line in the command row: the name shortens, the warning stays.
  const detail = t('trash.detail');
  if (confirm && purging) return <div className="confirm-bar" role="alertdialog" aria-label={t('trash.confirmLabel')}
    aria-describedby="trash-confirm-description" title={detail}
    onKeyDown={(event) => { if (event.key === 'Escape') { event.preventDefault(); dismiss(); } }}>
    <p id="trash-confirm-description">{confirm.name !== null ? <>
      <strong>{t('trash.deleteForever')}&nbsp;</strong>
      <span className="confirm-name">{confirm.nodes && confirm.nodes.length > 1 ? confirm.name : t('common.quoted', { name: confirm.name })}{confirm.folder ? (confirm.nodes && confirm.nodes.length > 1 ? t('trash.withFolders') : t('trash.withContent')) : ''}</span>
      <span className="confirm-note">?&nbsp;</span>
    </> : <strong>{t('trash.emptyForever')}&nbsp;</strong>}
      <span className="confirm-note">{t('trash.note')}</span></p>
    <div className="actions">
      <button className="action danger" onClick={() => {
        void live.send(confirm.nodes ? { command: 'purge', nodes: confirm.nodes, delete_remote: true } : { command: 'purge', delete_remote: true });
        dismiss();
      }}>{t('trash.purge')}</button>
      <button className="action" autoFocus onClick={dismiss}>{t('common.cancel')}</button>
    </div>
  </div>;
  return <>
    <Commands label={t('trash.commands')}>
      <button className="command" disabled={!!busy || !targets.length} onClick={() => void live.send({ command: 'restore', nodes: targets.map((entry) => entry.id) })}
        title={t('trash.restoreTip')}>
        <RotateCcw aria-hidden="true" />{t('trash.restore')}
      </button>
      {purging && <>
        <button ref={purge} className="command danger" disabled={!!busy || !targets.length} onClick={() => ask(targets)}
          title={t('trash.purgeTip')}>
          <XCircle aria-hidden="true" />{t('trash.purge')}
        </button>
        <button ref={emptyTrash} className="command danger" disabled={!!busy || empty} onClick={() => ask(null)}
          title={t('trash.emptyTip')}>
          <Trash2 aria-hidden="true" />{t('trash.empty')}
        </button>
      </>}
    </Commands>
    <Status live={live} quiet={quiet} listed={listed} />
  </>;
}
