import { ArrowRightLeft, CheckCircle2, ChevronRight, Clock3, Download, FilePlus2, FolderPlus, GitMerge, Loader2, Pause, PencilLine, Play, RotateCcw, Trash2, Upload, XCircle } from 'lucide-react';
import { useEffect, useRef } from 'react';
import type { DownloadJob } from './downloads';
import { failureReason, operationKind, remaining } from './EditBar';
import { importPercent, type SavedImport } from './importProgress';
import { offline, openVault, type Live, type Transfer } from './live';
import { dateFormat, numberFormat, t } from './i18n';
import { errorText } from './i18n/errors';
import { ReadingRow } from './ReadingUpload';
import { line } from './progressText';

type Entry = {
  id: string; kind: string; name: string | null; to: string | null; stage: string;
  bytes_done: number | null; bytes_total: number | null; attempts: number; retry_in_ms: number | null;
  reason: string | null; at: string;
  /** A file in parts: how many, and the one being sent. */
  parts?: number | null; part?: number | null;
  /** Part of the import from the Saved Messages, which has one row for all. */
  saved?: boolean;
  /** Of an upload still being read, which has one row for all. */
  reading?: boolean;
};
type Listing = {
  vault_id: string; active: Entry[]; recent: Entry[];
  downloads: { active: DownloadJob[]; recent: DownloadJob[] };
};

const kindIcons: Record<string, typeof Upload> = {
  upload: Upload, create_folder: FolderPlus, rename: PencilLine, move: ArrowRightLeft,
  trash: Trash2, restore: RotateCcw, new_version: FilePlus2, restore_version: RotateCcw, purge: XCircle,
};

const stageNames = ['queued', 'preparing', 'uploading', 'confirming', 'checking', 'retry', 'complete', 'failed', 'cancelled'] as const;

/** A stage of a queued operation, in the current language. */
function stageLabel(stage: string): string {
  const known = stageNames.find((name) => name === stage);
  return known ? t(`transfers.stages.${known}`) : stage;
}

const mega = numberFormat({ maximumFractionDigits: 1 });
function size(bytes: number) {
  return bytes >= 1e9 ? `${mega.format(bytes / 1e9)} GB` : bytes >= 1e6 ? `${mega.format(bytes / 1e6)} MB` : `${mega.format(bytes / 1e3)} KB`;
}
const when = dateFormat({ day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' });

/** How often the list is read again while the page is open. */
const REFRESH_MS = 2000;

/** Stages where cancelling still undoes the operation instead of only asking for it. */
const cancellable = new Set(['queued', 'preparing', 'uploading', 'retry']);

/** Stages of a file TDLib may be sending right now. */
const sending = new Set(['uploading', 'checking']);

/** Window of samples for the speed: long enough to smooth TDLib's bursts. */
const SPEED_WINDOW_MS = 10_000;

/**
 * Seconds left for the file being sent, from its recent progress; null
 * until a few seconds of samples exist.
 */
function useTimeLeft(id: string | null, sent: Transfer | null): number | null {
  const samples = useRef<{ id: string | null; points: { at: number; done: number }[] }>({ id: null, points: [] });
  if (samples.current.id !== id) samples.current = { id, points: [] };
  // The pause between two parts says nothing about the speed of the next.
  if (sent?.waiting) samples.current.points = [];
  if (!sent || sent.waiting) return null;
  const now = Date.now();
  const points = samples.current.points;
  if (points.length === 0 || points[points.length - 1].done !== sent.done) points.push({ at: now, done: sent.done });
  while (points.length > 2 && now - points[0].at > SPEED_WINDOW_MS) points.shift();
  const first = points[0];
  const last = points[points.length - 1];
  const elapsed = (last.at - first.at) / 1000;
  if (elapsed < 2 || last.done <= first.done) return null;
  return (sent.total - sent.done) / ((last.done - first.done) / elapsed);
}

function Row({ entry, live, sent }: { entry: Entry; live: Live; sent: Transfer | null }) {
  const total = entry.bytes_total ?? 0;
  // While TDLib sends the file, the live counter is newer than the catalog's.
  const left = useTimeLeft(sent ? entry.id : null, sent);
  const kind = { label: operationKind(entry.kind), Icon: kindIcons[entry.kind] ?? Clock3 };
  const bytesDone = sent ? sent.done : entry.bytes_done;
  const percent = total > 0 && bytesDone !== null ? Math.min(100, Math.floor((bytesDone / total) * 100)) : null;
  const done = entry.stage === 'complete';
  const failed = entry.stage === 'failed' || entry.stage === 'cancelled';
  const StateIcon = done ? CheckCircle2 : failed ? XCircle : Loader2;
  const stage = sent ? 'uploading' : entry.stage;
  let detail = stageLabel(stage);
  if (stage === 'uploading' && percent !== null) {
    const eta = left === null ? '' : remaining(left);
    const part = entry.parts && entry.part ? t('transfers.part', { part: entry.part, parts: entry.parts }) : '';
    detail = line(detail, [part, t('transfers.sizeOf', { done: size(bytesDone ?? 0), total: size(total) })], eta);
  }
  if (entry.stage === 'retry' && entry.retry_in_ms !== null) detail = t('transfers.retryIn', { seconds: Math.ceil(entry.retry_in_ms / 1000) });
  if (entry.stage === 'failed' && entry.reason) detail = t('transfers.failedReason', { reason: failureReason(entry.reason) });
  return <li className="transfer-row" data-state={done ? 'done' : failed ? 'failed' : 'active'}>
    <span className="transfer-kind" title={kind.label} aria-label={kind.label} role="img"><kind.Icon aria-hidden="true" /></span>
    <div className="transfer-main">
      <div className="transfer-title">
        <span className="transfer-name" title={entry.name ?? undefined}>{entry.name ?? t('transfers.item')}{entry.to && entry.to !== entry.name ? ` → ${entry.to}` : ''}</span>
        {total > 0 && <span className="transfer-meta">{size(total)}</span>}
      </div>
      {percent !== null && !done && !failed && stage === 'uploading' && <div className="progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
        <div className="progress-fill" style={{ width: `${percent}%` }} />
      </div>}
      <div className="transfer-detail"><StateIcon className={`transfer-state${!done && !failed ? ' spinning' : ''}`} aria-hidden="true" />{detail}</div>
    </div>
    <div className="transfer-side">
      <time className="transfer-time" dateTime={entry.at}>{when.format(new Date(entry.at))}</time>
      {failed && <button className="action" onClick={() => void live.send({ command: 'retry_operation', operation: entry.id })}
        title={t('transfers.retryTip')}>{t('transfers.retry')}</button>}
      {(cancellable.has(stage) || (entry.kind === 'upload' && entry.stage === 'checking')) && <button className="action" onClick={() => void live.send({ command: 'cancel_operation', operation: entry.id })}
        title={t('transfers.cancelTip')}>{t('transfers.cancel')}</button>}
    </div>
  </li>;
}

function DownloadRow({ item, live, received }: {
  item: DownloadJob; live: Live; received?: Transfer | null;
}) {
  const { state, at } = item;
  const { saved, error } = item.result ?? {};
  const ended = state === 'failed' || state === 'cancelled';
  const running = state === 'running' && live.status?.snapshot?.connection === 'Ready';
  const left = useTimeLeft(state === 'running' && received ? `download:${item.id}` : null, received ?? null);
  const total = received?.total ?? item.bytes ?? 0;
  const percent = state === 'running' && received && received.total > 0 ? Math.min(100, Math.floor((received.done / received.total) * 100)) : null;
  const StateIcon = state === 'complete' ? CheckCircle2 : ended ? XCircle : running ? Loader2 : Clock3;
  let detail = state === 'queued' ? t('transfers.downloadQueued')
    : state === 'complete' ? (saved ? t('transfers.downloadedIn', { path: saved }) : t('transfers.downloaded'))
      : state === 'failed' ? t('transfers.downloadFailed', { error: errorText(error) })
        : state === 'cancelled' ? stageLabel('cancelled')
          : running ? t('transfers.downloading') : t('transfers.downloadQueued');
  if (percent !== null && received) {
    const eta = left === null ? '' : remaining(left);
    detail = line(detail, [t('transfers.sizeOf', { done: size(received.done), total: size(received.total) })], eta);
  }
  return <li className="transfer-row" data-state={state === 'complete' ? 'done' : ended ? 'failed' : 'active'}>
    <span className="transfer-kind" title={t('transfers.download')} aria-label={t('transfers.download')} role="img"><Download aria-hidden="true" /></span>
    <div className="transfer-main">
      <div className="transfer-title">
        <span className="transfer-name" title={item.name}>{item.name}</span>
        {total > 0 && <span className="transfer-meta">{size(total)}</span>}
      </div>
      {percent !== null && <div className="progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
        <div className="progress-fill" style={{ width: `${percent}%` }} />
      </div>}
      <div className="transfer-detail" title={saved ?? undefined}><StateIcon className={`transfer-state${running ? ' spinning' : ''}`} aria-hidden="true" />{detail}</div>
    </div>
    <div className="transfer-side">
      {at && <time className="transfer-time" dateTime={at}>{when.format(new Date(at))}</time>}
      {(state === 'queued' || state === 'running') && <button className="action" onClick={() => void live.send({ command: 'cancel_download', job: item.id })} title={t(state === 'queued' ? 'transfers.removeTip' : 'transfers.stopTip')}>{t('transfers.cancel')}</button>}
    </div>
  </li>;
}

/** The import from the Saved Messages: one row, however many files it has. */
function ImportRow({ live, saved }: { live: Live; saved: SavedImport }) {
  const { paused, name, done, total } = saved;
  const waiting = !paused && offline(live);
  const vault_id = openVault(live.status);
  const left = useTimeLeft(paused || waiting ? null : 'import', paused || waiting ? null : { direction: 'upload', done: saved.moved, total: saved.bytes } as Transfer);
  const percent = importPercent(saved);
  const amount = t('transfers.sizeOf', { done: size(saved.moved), total: size(saved.bytes) });
  const label = t('saved.running');
  return <div className="import-row" data-paused={paused || undefined}>
    <span className="transfer-kind" title={label} aria-label={label} role="img"><Upload aria-hidden="true" /></span>
    <div className="transfer-main">
      <div className="transfer-title">
        <span className="transfer-name" title={name ?? undefined}>{name ?? label}</span>
        <span className="transfer-meta">{name ? size(saved.bytes) : t('saved.count', { done, total })}</span>
      </div>
      <div className="progress-track" role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
        <div className="progress-fill" style={{ width: `${percent}%` }} />
      </div>
      <div className="transfer-detail">{waiting ? t('saved.offline') : line(paused ? t('saved.paused') : '', [amount], left === null ? '' : remaining(left))}</div>
    </div>
    <div className="import-buttons">
      <button type="button" className="action" onClick={() => void live.send({ command: 'pause_saved', vault_id, paused: !paused })}>
        {paused ? <Play aria-hidden="true" /> : <Pause aria-hidden="true" />}{t(paused ? 'saved.resume' : 'saved.pause')}</button>
      <button type="button" className="action" title={t('saved.cancelTip')} onClick={() => void live.send({ command: 'cancel_saved', vault_id })}>{t('saved.cancel')}</button>
    </div>
  </div>;
}

/** A week after the realignment the list goes (see `left_out`). */
const LEFT_OUT_KEPT_MS = 7 * 24 * 60 * 60 * 1000;
const day = dateFormat({ day: '2-digit', month: '2-digit' });

/**
 * STORAGE-03, phase 3: the changes a realignment left out, as one row like
 * the others; the whole row opens the window that puts them back.
 */
function LeftOutRow({ entries, open }: { entries: { left_at: string }[]; open: () => void }) {
  const last = entries.reduce((latest, entry) => Math.max(latest, Date.parse(entry.left_at) || 0), 0);
  return <button type="button" className="transfer-row left-out-open" onClick={open} title={t('leftOut.review')}>
    <span className="transfer-kind left-out-kind" aria-hidden="true"><GitMerge /></span>
    <span className="transfer-main">
      <span className="transfer-title"><span className="transfer-name">{t('leftOut.rowTitle', { count: entries.length })}</span></span>
      <span className="transfer-detail">{t('leftOut.rowDetail', { date: day.format(new Date(last + LEFT_OUT_KEPT_MS)) })}</span>
    </span>
    <ChevronRight className="left-out-chevron" aria-hidden="true" />
  </button>;
}

/**
 * Operations not yet confirmed on the channel and the latest closed ones,
 * read from the local catalog alongside the archive's downloads.
 */
export function Transfers({ live, openLeftOut }: { live: Live; openLeftOut?: () => void }) {
  const running = live.status?.snapshot?.busy ?? null;
  const listing = live.lastOk.transfers?.result as Listing | undefined;
  const snapshot = live.status?.snapshot;
  const vault = (snapshot?.selection ?? snapshot?.saved_selection)?.vault_id;

  useEffect(() => {
    const read = () => { if (!live.status?.snapshot?.busy) void live.send({ command: 'transfers' }); };
    read();
    const timer = window.setInterval(read, REFRESH_MS);
    return () => window.clearInterval(timer);
    // The interval reads the latest state through `live` itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vault]);
  // STORAGE-03, phase 3: the changes a realignment left out, read when the
  // page opens and again after a realignment or after some were put back.
  const putBack = live.lastOk.apply_left_out?.id;
  const realigned = live.lastOk.realign_vault?.id;
  useEffect(() => {
    if (openLeftOut) void live.send({ command: 'left_out' });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vault, putBack, realigned]);
  const leftOutList = (live.lastOk.left_out?.result ?? null) as { vault_id?: string; entries?: { left_at: string }[] } | null;
  const leftOutEntries = leftOutList?.vault_id === vault ? leftOutList?.entries ?? [] : [];

  if (!listing || listing.vault_id !== vault) return <div className="table-empty"><Loader2 className="spinning" aria-hidden="true" /><p>{t('transfers.reading')}</p></div>;
  const task = live.status?.snapshot?.task;
  // TDLib's live upload counter names no operation: give it to the one
  // upload being sent, matched by size when several are.
  const upload = live.status?.transfer?.direction === 'upload' ? live.status.transfer : null;
  const candidates = upload ? listing.active.filter((entry) => entry.kind === 'upload' && sending.has(entry.stage)) : [];
  const owner = candidates.length === 1 ? candidates[0]
    : candidates.find((entry) => entry.bytes_total === upload?.total);
  const sentBy = (entry: Entry) => (owner && entry.id === owner.id ? upload : null);
  const received = task === 'download_file' && live.status?.transfer?.direction === 'download' ? live.status.transfer : null;
  // Opening a file also runs in the background, without a row. An export is
  // followed where it is started, in Settings.
  const opening = task === 'open_file';
  const saved = snapshot?.saved;
  const active = listing.active.filter((entry) => !entry.saved && !entry.reading);
  const reading = snapshot?.reading ?? [];
  const activeCount = reading.length + active.length + listing.downloads.active.length;
  const recent = [
    ...listing.recent.map((entry) => ({ at: entry.at, row: <Row key={entry.id} entry={entry} live={live} sent={null} /> })),
    ...listing.downloads.recent.map((item) => ({ at: item.at, row: <DownloadRow key={item.id} item={item} live={live} /> })),
  ].sort((a, b) => b.at.localeCompare(a.at));
  return <div className="transfers">
    <section>
      <h2>{t('transfers.active')}</h2>
      {opening && <p className="hint">{t('transfers.openingFile')}</p>}
      {saved && <ImportRow live={live} saved={saved} />}
      {activeCount === 0 && saved ? null : activeCount === 0 && !opening ? <p className="hint">{t('transfers.none')}</p>
        : <ul>
          {reading.map((one) => <ReadingRow key={one.id} one={one} live={live} />)}
          {listing.downloads.active.map((item) => <DownloadRow key={item.id} item={item} live={live} received={item.state === 'running' ? received : null} />)}
          {active.map((entry) => <Row key={entry.id} entry={entry} live={live} sent={sentBy(entry)} />)}
        </ul>}
    </section>
    {openLeftOut && leftOutEntries.length > 0 && <section>
      <h2>{t('leftOut.section')}</h2>
      <ul><li><LeftOutRow entries={leftOutEntries} open={openLeftOut} /></li></ul>
    </section>}
    <section>
      <h2>{t('transfers.recent')}</h2>
      {recent.length === 0 ? <p className="hint">{t('transfers.noneRecent')}</p> : <ul>{recent.map((item) => item.row)}</ul>}
    </section>
    {running === 'transfers' && <span className="sr-only">{t('transfers.updating')}</span>}
  </div>;
}
