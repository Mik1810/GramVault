import { ArrowRightLeft, CheckCircle2, Clock3, FilePlus2, FolderPlus, Loader2, PencilLine, RotateCcw, Trash2, Upload, XCircle } from 'lucide-react';
import { useEffect } from 'react';
import { failureReasons } from './EditBar';
import type { Live } from './live';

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
};

const stages: Record<string, string> = {
  queued: 'In coda', preparing: 'Preparazione del file', uploading: 'Invio a Telegram', confirming: 'Conferma sul canale',
  checking: 'Verifica sul canale', retry: 'Nuovo tentativo', complete: 'Confermata', failed: 'Non riuscita', cancelled: 'Annullata',
};

const mega = new Intl.NumberFormat('it-IT', { maximumFractionDigits: 1 });
function size(bytes: number) {
  return bytes >= 1e9 ? `${mega.format(bytes / 1e9)} GB` : bytes >= 1e6 ? `${mega.format(bytes / 1e6)} MB` : `${mega.format(bytes / 1e3)} KB`;
}
const when = new Intl.DateTimeFormat('it-IT', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' });

/** How often the list is read again while the page is open. */
const REFRESH_MS = 2000;

/** Stages where cancelling still undoes the operation instead of only asking for it. */
const cancellable = new Set(['queued', 'preparing', 'uploading', 'retry']);

function Row({ entry, live }: { entry: Entry; live: Live }) {
  const kind = kinds[entry.kind] ?? { label: entry.kind, Icon: Clock3 };
  const total = entry.bytes_total ?? 0;
  const percent = total > 0 && entry.bytes_done !== null ? Math.min(100, Math.floor((entry.bytes_done / total) * 100)) : null;
  const done = entry.stage === 'complete';
  const failed = entry.stage === 'failed' || entry.stage === 'cancelled';
  const StateIcon = done ? CheckCircle2 : failed ? XCircle : Loader2;
  let detail = stages[entry.stage] ?? entry.stage;
  if (entry.stage === 'retry' && entry.retry_in_ms !== null) detail = `Nuovo tentativo tra ${Math.ceil(entry.retry_in_ms / 1000)} s`;
  if (entry.stage === 'failed' && entry.reason) detail = `Non riuscita: ${failureReasons[entry.reason] ?? entry.reason}`;
  return <li className="transfer-row" data-state={done ? 'done' : failed ? 'failed' : 'active'}>
    <span className="transfer-kind" title={kind.label} aria-label={kind.label} role="img"><kind.Icon aria-hidden="true" /></span>
    <div className="transfer-main">
      <div className="transfer-title">
        <span className="transfer-name" title={entry.name ?? undefined}>{entry.name ?? 'Elemento'}{entry.to && entry.to !== entry.name ? ` → ${entry.to}` : ''}</span>
        {total > 0 && <span className="transfer-meta">{size(total)}</span>}
      </div>
      {percent !== null && !done && !failed && entry.stage === 'uploading' && <div className="progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
        <div className="progress-fill" style={{ width: `${percent}%` }} />
      </div>}
      <div className="transfer-detail"><StateIcon className={`transfer-state${!done && !failed ? ' spinning' : ''}`} aria-hidden="true" />{detail}</div>
    </div>
    <div className="transfer-side">
      <time className="transfer-time" dateTime={entry.at}>{when.format(new Date(entry.at))}</time>
      {failed && <button className="action" onClick={() => void live.send({ command: 'retry_operation', operation: entry.id })}
        title="Mette di nuovo in coda la stessa modifica, controllata sullo stato attuale dell’archivio">Riprova</button>}
      {cancellable.has(entry.stage) && <button className="action" onClick={() => void live.send({ command: 'cancel_operation', operation: entry.id })}
        title="Annulla prima della conferma sul canale; nulla viene cancellato da Telegram">Annulla</button>}
    </div>
  </li>;
}

/**
 * Operations not yet confirmed on the channel and the latest closed ones,
 * read from the local catalog. Read-only for now: retry and cancel come next.
 */
export function Transfers({ live }: { live: Live }) {
  const running = live.status?.snapshot?.busy ?? null;
  const listing = live.lastOk.transfers?.result as Listing | undefined;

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
  return <div className="transfers">
    <section>
      <h2>In corso</h2>
      {task && <p className="hint">{task === 'export_vault' ? 'Export in corso in sottofondo.' : task === 'open_file' ? 'Apertura di un file in corso.' : 'Download in corso.'}</p>}
      {listing.active.length === 0 && !task ? <p className="hint">Nessuna operazione in attesa: tutto è confermato sul canale.</p>
        : <ul>{listing.active.map((entry) => <Row key={entry.id} entry={entry} live={live} />)}</ul>}
    </section>
    <section>
      <h2>Recenti</h2>
      {listing.recent.length === 0 ? <p className="hint">Nessuna operazione conclusa.</p>
        : <ul>{listing.recent.map((entry) => <Row key={entry.id} entry={entry} live={live} />)}</ul>}
    </section>
    {running === 'transfers' && <span className="sr-only">Aggiornamento</span>}
  </div>;
}
