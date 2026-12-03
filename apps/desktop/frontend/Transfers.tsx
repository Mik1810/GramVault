import { ArrowRightLeft, CheckCircle2, Clock3, Download, FilePlus2, FolderPlus, Loader2, PencilLine, RotateCcw, Trash2, Upload, XCircle } from 'lucide-react';
import { useEffect, useRef } from 'react';
import { cancelQueued, useDownloads, type DownloadItem } from './downloads';
import { failureReasons, remaining } from './EditBar';
import type { Live, Transfer } from './live';
import { dateFormat, numberFormat } from './i18n';
import { errorText, type UserError } from './i18n/errors';

type Entry = {
  id: string; kind: string; name: string | null; to: string | null; stage: string;
  bytes_done: number | null; bytes_total: number | null; attempts: number; retry_in_ms: number | null;
  reason: string | null; at: string;
};
type Listing = { active: Entry[]; recent: Entry[] };

const kinds: Record<string, { label: string; Icon: typeof Upload }> = {
  upload: { label: 'Caricamento', Icon: Upload },
  create_folder: { label: 'Nuova cartella', Icon: FolderPlus },
  rename: { label: 'Rinomina', Icon: PencilLine },
  move: { label: 'Spostamento', Icon: ArrowRightLeft },
  trash: { label: 'Cestino', Icon: Trash2 },
  restore: { label: 'Ripristino', Icon: RotateCcw },
  new_version: { label: 'Nuova versione', Icon: FilePlus2 },
  purge: { label: 'Eliminazione definitiva', Icon: XCircle },
};

const stages: Record<string, string> = {
  queued: 'In coda', preparing: 'Preparazione del file', uploading: 'Invio a Telegram', confirming: 'Conferma sul canale',
  checking: 'Verifica sul canale', retry: 'Nuovo tentativo', complete: 'Confermata', failed: 'Non riuscita', cancelled: 'Annullata',
};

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
  if (!sent) return null;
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
  const left = useTimeLeft(sent ? entry.id : null, sent);
  const kind = kinds[entry.kind] ?? { label: entry.kind, Icon: Clock3 };
  const total = entry.bytes_total ?? 0;
  // While TDLib sends the file, the live counter is newer than the catalog's.
  const bytesDone = sent ? sent.done : entry.bytes_done;
  const percent = total > 0 && bytesDone !== null ? Math.min(100, Math.floor((bytesDone / total) * 100)) : null;
  const done = entry.stage === 'complete';
  const failed = entry.stage === 'failed' || entry.stage === 'cancelled';
  const StateIcon = done ? CheckCircle2 : failed ? XCircle : Loader2;
  const stage = sent ? 'uploading' : entry.stage;
  let detail = stages[stage] ?? stage;
  if (sent && percent !== null) {
    const eta = left === null ? '' : remaining(left);
    detail = `${detail} · ${size(bytesDone ?? 0)} di ${size(total)}${eta ? ` · ${eta}` : ''}`;
  }
  if (entry.stage === 'retry' && entry.retry_in_ms !== null) detail = `Nuovo tentativo tra ${Math.ceil(entry.retry_in_ms / 1000)} s`;
  if (entry.stage === 'failed' && entry.reason) detail = `Non riuscita: ${failureReasons[entry.reason] ?? entry.reason}`;
  return <li className="transfer-row" data-state={done ? 'done' : failed ? 'failed' : 'active'}>
    <span className="transfer-kind" title={kind.label} aria-label={kind.label} role="img"><kind.Icon aria-hidden="true" /></span>
    <div className="transfer-main">
      <div className="transfer-title">
        <span className="transfer-name" title={entry.name ?? undefined}>{entry.name ?? 'Elemento'}{entry.to && entry.to !== entry.name ? ` → ${entry.to}` : ''}</span>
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
        title="Mette di nuovo in coda la stessa modifica, controllata sullo stato attuale dell’archivio">Riprova</button>}
      {(cancellable.has(stage) || (entry.kind === 'upload' && entry.stage === 'checking')) && <button className="action" onClick={() => void live.send({ command: 'cancel_operation', operation: entry.id })}
        title="Ferma l’invio prima della conferma sul canale; un file già arrivato sul canale non viene toccato">Annulla</button>}
    </div>
  </li>;
}

/**
 * A download of this session: running (with TDLib's counter), waiting in
 * the queue, or ended. Downloads change nothing on the channel, so they are
 * not in the catalog's operations; the window keeps them.
 */
function DownloadRow({ item, state, received, error, saved, at }: {
  item: DownloadItem; state: 'running' | 'queued' | 'done' | 'failed';
  received?: Transfer | null; error?: UserError | null; saved?: string | null; at?: string;
}) {
  const left = useTimeLeft(state === 'running' && received ? `download:${item.id}` : null, received ?? null);
  const total = received?.total ?? item.bytes ?? 0;
  const percent = state === 'running' && received && received.total > 0 ? Math.min(100, Math.floor((received.done / received.total) * 100)) : null;
  const StateIcon = state === 'done' ? CheckCircle2 : state === 'failed' ? XCircle : state === 'queued' ? Clock3 : Loader2;
  let detail = state === 'queued' ? 'In coda: parte quando finisce il download precedente'
    : state === 'done' ? `Scaricato${saved ? ` in ${saved}` : ''}`
      : state === 'failed' ? `Non riuscito: ${errorText(error)}`
        : 'Download e verifica';
  if (percent !== null && received) {
    const eta = left === null ? '' : remaining(left);
    detail = `${detail} · ${size(received.done)} di ${size(received.total)}${eta ? ` · ${eta}` : ''}`;
  }
  return <li className="transfer-row" data-state={state === 'done' ? 'done' : state === 'failed' ? 'failed' : 'active'}>
    <span className="transfer-kind" title="Download" aria-label="Download" role="img"><Download aria-hidden="true" /></span>
    <div className="transfer-main">
      <div className="transfer-title">
        <span className="transfer-name" title={item.name}>{item.name}</span>
        {total > 0 && <span className="transfer-meta">{size(total)}</span>}
      </div>
      {percent !== null && <div className="progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
        <div className="progress-fill" style={{ width: `${percent}%` }} />
      </div>}
      <div className="transfer-detail" title={saved ?? undefined}><StateIcon className={`transfer-state${state === 'running' ? ' spinning' : ''}`} aria-hidden="true" />{detail}</div>
    </div>
    <div className="transfer-side">
      {at && <time className="transfer-time" dateTime={at}>{when.format(new Date(at))}</time>}
      {state === 'queued' && <button className="action" onClick={() => cancelQueued(item.id)} title="Toglie il file dalla coda dei download">Annulla</button>}
    </div>
  </li>;
}

/**
 * Operations not yet confirmed on the channel and the latest closed ones,
 * read from the local catalog, with the downloads of this session.
 */
export function Transfers({ live }: { live: Live }) {
  const running = live.status?.snapshot?.busy ?? null;
  const listing = live.lastOk.transfers?.result as Listing | undefined;
  const queue = useDownloads();

  useEffect(() => {
    const read = () => { if (!live.status?.snapshot?.busy) void live.send({ command: 'transfers' }); };
    read();
    const timer = window.setInterval(read, REFRESH_MS);
    return () => window.clearInterval(timer);
    // The interval reads the latest state through `live` itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  if (!listing) return <div className="table-empty"><Loader2 className="spinning" aria-hidden="true" /><p>Lettura dei trasferimenti…</p></div>;
  const task = live.status?.snapshot?.task;
  // TDLib's live upload counter names no operation: give it to the one
  // upload being sent, matched by size when several are.
  const upload = live.status?.transfer?.direction === 'upload' ? live.status.transfer : null;
  const candidates = upload ? listing.active.filter((entry) => entry.kind === 'upload' && sending.has(entry.stage)) : [];
  const owner = candidates.length === 1 ? candidates[0] : candidates.find((entry) => entry.bytes_total === upload?.total);
  const sentBy = (entry: Entry) => (owner && entry.id === owner.id ? upload : null);
  const received = live.status?.transfer?.direction === 'download' ? live.status.transfer : null;
  // Opening a file or an export also runs in the background, without a row.
  const otherTask = task && task !== 'download_file' ? task : null;
  const activeCount = listing.active.length + (queue.current ? 1 : 0) + queue.queued.length;
  // Catalog operations and this session's downloads, newest first.
  const recent = [
    ...listing.recent.map((entry) => ({ at: entry.at, row: <Row key={entry.id} entry={entry} live={live} sent={null} /> })),
    ...queue.done.map((item) => ({ at: item.at, row: <DownloadRow key={`${item.id}:${item.at}`} item={item} state={item.ok ? 'done' : 'failed'} error={item.error} saved={item.saved} at={item.at} /> })),
  ].sort((a, b) => b.at.localeCompare(a.at));
  return <div className="transfers">
    <section>
      <h2>In corso</h2>
      {otherTask && <p className="hint">{otherTask === 'export_vault' ? 'Export in corso in sottofondo.' : 'Apertura di un file in corso.'}</p>}
      {activeCount === 0 && !otherTask ? <p className="hint">Nessuna operazione in attesa: tutto è confermato sul canale.</p>
        : <ul>
          {queue.current && <DownloadRow item={queue.current} state="running" received={received} />}
          {queue.queued.map((item) => <DownloadRow key={item.id} item={item} state="queued" />)}
          {listing.active.map((entry) => <Row key={entry.id} entry={entry} live={live} sent={sentBy(entry)} />)}
        </ul>}
    </section>
    <section>
      <h2>Recenti</h2>
      {recent.length === 0 ? <p className="hint">Nessuna operazione conclusa.</p> : <ul>{recent.map((item) => item.row)}</ul>}
    </section>
    {running === 'transfers' && <span className="sr-only">Aggiornamento</span>}
  </div>;
}
