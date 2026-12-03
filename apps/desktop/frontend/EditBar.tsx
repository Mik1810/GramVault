import { invoke } from '@tauri-apps/api/core';
import { Download, ExternalLink, FolderPlus, FolderUp, PencilLine, RotateCcw, Share2, Trash2, Upload, X, XCircle } from 'lucide-react';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import type { Entry, Folder } from './demo';
import { startDownloads } from './downloads';
import { CheckReport, checkProblems, type Check } from './CheckReport';
import { Commands } from './Overflow';
import { numberFormat, t } from './i18n';
import { ErrorDetails, errorText } from './i18n/errors';
import { blocking, labels, offline, openCommand, purgeRemote, type Command, type Finished, type Live, type Transfer } from './live';

/** What the download queue keeps of a file entry. */
export function downloadItem(entry: Entry) {
  return { id: entry.id, name: entry.name, bytes: entry.kind === 'file' && entry.bytes !== null ? Number(entry.bytes) : null };
}

type Kind = 'folder';

const fields: Record<Kind, { label: string; placeholder: string; submit: string }> = {
  folder: { label: 'Nome della nuova cartella', placeholder: 'Nuova cartella', submit: 'Crea' },
};

/** Commands whose progress is a transfer bar. */
const transfers = new Set(['import_folder', 'download_file', 'open_file', 'export_vault', 'drain_uploads']);

const edits = new Set(['retry_operation', 'cancel_operation', 'import_folder', 'import_paths', 'download_file', 'create_folder', 'rename', 'move', 'trash', 'purge', 'restore', 'export_vault', 'open_file', 'background_drain', 'startup_check', 'reconnect_check']);

/** The automatic channel checks: after opening and after a reconnection. */
const channelChecks = new Set(['startup_check', 'reconnect_check']);

function typing(target: EventTarget | null) {
  return target instanceof HTMLElement && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName));
}

const reasons: Record<string, string> = {
  too_large: 'troppo grande: Telegram accetta file fino a 2000 MB',
  no_space: 'spazio su disco insufficiente per prepararlo',
  name_taken: 'esiste già un elemento con questo nome',
  link: 'è un collegamento, non un file',
  unreadable: 'non leggibile',
  in_use: 'non si può leggere, forse è aperto in un’altra app: chiudila e riprova',
  changed: 'è cambiato mentre veniva preparato: riprova quando non viene più modificato',
  invalid_name: 'nome non valido',
  too_many_items: 'troppi elementi in una volta',
};

type Skipped = { name: string | null; reason: string };

/** One line for the outcome of the last command, in the user's words. */
function outcome(item: Finished): string {
  const title = labels[item.command] ?? item.command;
  if (!item.ok) return `${title} non riuscito: ${errorText(item.error)}`;
  const result = (item.result ?? {}) as { name?: string; saved?: string; files?: number; folders?: number; skipped?: Skipped[] };
  switch (item.command) {
    case 'retry_operation': return 'Di nuovo in coda: GramVault la conferma sul canale in sottofondo.';
    case 'cancel_operation': {
      const outcome = (item.result as { outcome?: string } | null)?.outcome;
      return outcome === 'cancelled' ? 'Operazione annullata. Nulla è stato cancellato da Telegram.'
        : outcome === 'pending_reconciliation' ? 'Annullamento richiesto: l’operazione era già sul canale, GramVault la verifica prima di fermarla.'
          : outcome === 'already_complete' ? 'L’operazione era già confermata: non si può annullare.'
            : 'L’operazione era già conclusa.';
    }
    case 'download_file': {
      const reused = (item.result as { reused?: boolean } | null)?.reused;
      return reused ? `Già nei download, non modificato: ${result.saved ?? result.name ?? 'file'}` : `Scaricato: ${result.saved ?? result.name ?? 'file'}`;
    }
    case 'open_file': {
      const reused = (item.result as { reused?: boolean } | null)?.reused;
      return `${reused ? 'Aperto dai download' : 'Salvato nei download e aperto'}: ${result.name ?? 'file'}`;
    }
    case 'import_paths': {
      const parts = [];
      if (result.files) parts.push(result.files === 1 ? '1 file' : `${result.files} file`);
      if (result.folders) parts.push(result.folders === 1 ? '1 cartella' : `${result.folders} cartelle`);
      const skipped = (result.skipped ?? []).map((item) => `${item.name ? `«${item.name}»` : 'Un elemento'}: ${reasons[item.reason] ?? item.reason}`);
      if (!parts.length && skipped.length) return `Non caricato. ${skipped.join(' · ')}`;
      return `In coda: ${parts.join(' e ')}. Il caricamento continua in sottofondo, puoi continuare a usare GramVault.${skipped.length ? ` Saltati: ${skipped.join(' · ')}` : ''}`;
    }
    case 'background_drain': {
      const drained = result as { all_confirmed?: boolean; failed?: number };
      if (drained.all_confirmed) return 'Tutte le modifiche sono confermate sul canale.';
      return drained.failed ? `Coda completata: ${drained.failed === 1 ? 'un’operazione non è riuscita' : `${drained.failed} operazioni non sono riuscite`}, vedi sopra.` : `${title}: completato`;
    }
    case 'startup_check': case 'reconnect_check': {
      const check = (item.result ?? {}) as Check;
      const problems = checkProblems(item.result);
      const applied = check.replay_applied ? ` Applicate ${check.replay_applied === 1 ? '1 modifica arrivata' : `${check.replay_applied} modifiche arrivate`} dal canale.` : '';
      const when = item.command === 'reconnect_check' ? 'dopo la riconnessione' : '';
      return problems.length ? `Controllo del canale${when ? ` ${when}` : ''}: ${problems.join(' · ')}.${applied}`
        : `Canale controllato${when ? ` ${when}` : ''}: tutto in ordine.${applied}`;
    }
    case 'purge': {
      const count = (item.result as { purged?: number } | null)?.purged ?? 0;
      return `${count === 1 ? '1 elemento' : `${count} elementi`} in eliminazione definitiva: escono dall’archivio appena il canale lo conferma.`;
    }
    case 'move': case 'trash': case 'restore': {
      // A selection: some elements may be refused while the others go ahead.
      const batch = item.result as { done?: number; failed?: { name: string | null; reason: string }[] } | null;
      if (batch?.failed?.length) {
        const refused = batch.failed.map((entry) => `${entry.name ? `«${entry.name}»` : 'Un elemento'}: ${failureReasons[entry.reason] ?? entry.reason}`);
        return `${title}: ${batch.done ?? 0} in coda. Non riuscito per ${refused.join(' · ')}`;
      }
      if (batch?.done && batch.done > 1) return `${title}: ${batch.done} elementi in coda, confermati sul canale a breve`;
      return `${title}: in coda, confermata sul canale a breve`;
    }
    case 'create_folder': case 'rename':
      return `${title}: in coda, confermata sul canale a breve`;
    default: return `${title}: confermato sul canale`;
  }
}

const mega = numberFormat({ maximumFractionDigits: 1 });

function megabytes(bytes: number) {
  return bytes >= 1e9 ? `${mega.format(bytes / 1e9)} GB` : `${mega.format(bytes / 1e6)} MB`;
}

export function remaining(seconds: number) {
  if (!Number.isFinite(seconds) || seconds <= 0) return '';
  if (seconds < 60) return `circa ${Math.max(1, Math.round(seconds))} s`;
  if (seconds < 3600) return `circa ${Math.round(seconds / 60)} min`;
  return `circa ${mega.format(seconds / 3600)} h`;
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
    if (list.length && fresh.done < list[list.length - 1].done) list.length = 0;
    list.push({ at: now, done: fresh.done });
    while (list.length > 2 && now - list[0].at > 8000) list.shift();
    sticky.current.transfer = fresh;
  }
  const shown = sticky.current.transfer;
  const first = sticky.current.samples[0];
  const rate = fresh && first && now - first.at > 1000 ? (fresh.done - first.done) / ((now - first.at) / 1000) : 0;
  const percent = shown && shown.total > 0 ? Math.min(100, Math.floor((shown.done / shown.total) * 100)) : null;
  const finishing = shown !== null && !fresh;
  const eta = fresh && rate > 0 ? remaining((fresh.total - fresh.done) / rate) : '';
  const title = wanted === 'upload' ? 'Caricamento' : busy === 'open_file' ? 'Apertura' : 'Download';
  return <div className="progress">
    <div className="progress-head">
      <strong>{title}</strong>
      <span>{percent !== null ? `${finishing ? 100 : percent}%` : ''}</span>
    </div>
    <div className="progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
      <div className={`progress-fill${percent === null ? ' indeterminate' : ''}`} style={percent === null ? undefined : { width: `${finishing ? 100 : percent}%` }} />
    </div>
    <p className="hint">{!shown ? (wanted === 'upload' ? 'Preparazione del file…' : 'Avvio del download…')
      : finishing ? `${megabytes(shown.total)} trasferiti · conferma su Telegram…`
        : `${megabytes(shown.done)} di ${megabytes(shown.total)}${rate > 0 ? ` · ${megabytes(rate)}/s` : ''}${eta ? ` · ${eta}` : ''}`}</p>
  </div>;
}
type Failure = { name: string | null; kind: string; reason: string | null };

const failureKinds: Record<string, string> = {
  upload: 'Caricamento', create_folder: 'Nuova cartella', rename: 'Rinomina', move: 'Spostamento',
  trash: 'Cestino', restore: 'Ripristino', new_version: 'Nuova versione',
};

export const failureReasons: Record<string, string> = {
  name_taken: 'nella cartella esiste già un elemento con questo nome',
  missing: 'l’elemento o la cartella di destinazione non esiste più',
  not_folder: 'la destinazione non è una cartella',
  changed: 'l’elemento è stato modificato nel frattempo',
  cycle: 'una cartella non può finire dentro se stessa',
  too_deep: 'si supererebbe la profondità massima delle cartelle',
  read_only: 'l’archivio è in sola lettura',
  in_trash: 'la cartella di destinazione è nel cestino',
  not_in_trash: 'l’elemento non è nel cestino',
  has_children: 'la cartella contiene ancora elementi',
  folder_changed: 'la cartella di destinazione è cambiata',
  permissions: 'permessi del canale insufficienti',
  disk_budget: 'spazio su disco insufficiente',
  source_changed: 'il file è cambiato mentre veniva preparato',
  source_unreadable: 'il file non si può leggere, forse è aperto in un’altra app: chiudila e premi Riprova',
  leased: 'un’operazione in corso sta usando questa parte dell’archivio',
  unconfirmed: 'ha già una modifica non ancora confermata sul canale',
  invalid_data: 'dati non validi',
  network: 'errore di rete ripetuto',
  rate_limited: 'Telegram ha limitato le richieste',
};

/** Queued operations that failed: kept on screen until closed. */
function Failures({ live }: { live: Live }) {
  const report = live.results.find((item) => item.command === 'queue_failed');
  const [dismissed, setDismissed] = useState<Finished | null>(null);
  if (!report || report === dismissed) return null;
  const failed = ((report.result ?? {}) as { failed?: Failure[] }).failed ?? [];
  if (!failed.length) return null;
  return <div className="toast failed" role="alert">
    <div className="failure-list">
      <strong>{failed.length === 1 ? 'Un’operazione non è riuscita' : `${failed.length} operazioni non sono riuscite`}</strong>
      <ul>{failed.slice(0, 4).map((item, index) => <li key={index}>
        {failureKinds[item.kind] ?? item.kind} di «{item.name ?? 'elemento'}»: {failureReasons[item.reason ?? ''] ?? item.reason ?? 'motivo sconosciuto'}
      </li>)}</ul>
      {failed.length > 4 && <p className="hint">e altre {failed.length - 4}.</p>}
    </div>
    <button className="toast-close" aria-label="Chiudi" title="Chiudi" onClick={() => setDismissed(report)}><X aria-hidden="true" /></button>
  </div>;
}

/** Offline notice, pending work and the last outcome, as a small toast. */
function MainToast({ live }: { live: Live }) {
  // Only edits and transfers are shown: reading the channel list, the cache
  // usage or the status is too short to deserve a notice.
  const running = live.status?.snapshot?.busy ?? null;
  const busy = running && (edits.has(running) || transfers.has(running)) ? running : null;
  const task = live.status?.snapshot?.task ?? null;
  const pending = live.status?.snapshot?.pending_operations ?? 0;
  const jobs = live.status?.snapshot?.interrupted_jobs ?? 0;
  const last = live.results.find((item) => edits.has(item.command));
  const [hidden, setHidden] = useState<Finished | null>(null);
  // A failed background step must not hide behind the queue message.
  const queueFailed = last?.command === 'background_drain' && !last.ok && last !== hidden;
  const message = offline(live) ? 'Telegram non è raggiungibile: le modifiche riprendono quando torna la connessione.'
    : queueFailed ? `La coda non avanza: ${errorText(last?.error)} GramVault riprova da solo.`
    : busy ? `${labels[busy] ?? busy} in corso… Il risultato compare quando Telegram conferma.`
      : live.notice ?? (pending > 0 || jobs > 0 ? `${pending + jobs === 1 ? '1 modifica' : `${pending + jobs} modifiche`} in coda: GramVault le conferma sul canale in sottofondo.`
        : last && last !== hidden ? outcome(last) : null);
  const transfer = live.status?.transfer ?? null;
  // A success notice leaves by itself after 5 s, fading out downwards.
  // Failures and skipped items stay until closed.
  const partial = (last?.result ?? {}) as { skipped?: unknown[]; failed?: unknown };
  // Problems stay on screen until closed, like skipped items.
  const skipped = (partial.skipped?.length ?? 0) + (Array.isArray(partial.failed) && last?.command !== 'background_drain' ? partial.failed.length : 0)
    + (last && channelChecks.has(last.command) ? checkProblems(last.result).length : 0);
  const fades = !!last && last.ok && !skipped && !busy && !task && !live.notice && message === outcome(last);
  const [fading, setFading] = useState<Finished | null>(null);
  useEffect(() => {
    if (!fades || !last) return;
    const fade = window.setTimeout(() => setFading(last), 5000);
    const hide = window.setTimeout(() => setHidden(last), 5400);
    return () => { window.clearTimeout(fade); window.clearTimeout(hide); };
  }, [fades, last]);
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
  const failed = offline(live) || (!busy && !live.notice && last && (!last.ok || nothingQueued) && last !== hidden);
  // A check that found problems carries its full report, opened on request.
  const report = !!last && last.ok && channelChecks.has(last.command) && message === outcome(last) && checkProblems(last.result).length > 0;
  // A failed command keeps its technical detail one click away.
  const failure = !!last && !last.ok && (queueFailed || message === outcome(last)) ? last.error : null;
  return <div className={`toast${failed ? ' failed' : ''}${fading === last && fades ? ' fading' : ''}${report || failure ? ' with-report' : ''}`} role="status" aria-live="polite">
    {report ? <div className="toast-report"><span>{message}</span><details><summary>Resoconto</summary><CheckReport result={last.result} /></details></div>
      : failure ? <div className="toast-report"><span>{message}</span><ErrorDetails error={failure} /></div>
        : <span>{message}</span>}
    {!busy && last && message === outcome(last) && <button className="toast-close" aria-label="Chiudi" title="Chiudi" onClick={() => setHidden(last)}><X aria-hidden="true" /></button>}
  </div>;
}

/** Notices stacked at the bottom right: failures above, progress below. */
function Status({ live }: { live: Live }) {
  return <div className="toasts">
    <Failures live={live} />
    <MainToast live={live} />
  </div>;
}
/**
 * Explorer commands on the open vault. The target folder or file is captured
 * when the command is sent, so navigating afterwards never changes it. Edits
 * are queued and confirmed on the channel in the background.
 */
export function EditBar({ live, folder, selected, many = [], rename }: { live: Live; folder: Folder; selected: Entry | undefined; many?: Entry[]; rename: (id: string) => void }) {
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

  async function exportAll() {
    setKind(null);
    const destination = await invoke<string | null>('pick_folder', { title: t('pickers.export') }).catch(() => null);
    if (destination) void live.send({ command: 'export_vault', destination });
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
    startDownloads(live, files.map(downloadItem));
  }

  // F2 renames and Canc trashes the selection, outside text fields.
  useEffect(() => {
    function key(event: KeyboardEvent) {
      if (event.key === 'Escape') { setKind(null); return; }
      if (busy || !targets.length || typing(event.target)) return;
      if (event.key === 'F2') { event.preventDefault(); startRename(); }
      else if (event.key === 'Delete') { event.preventDefault(); trash(); }
    }
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });

  const field = kind ? fields[kind] : null;
  const file = single?.kind === 'file' ? single : undefined;
  return <>
    <Commands label="Comandi">
      <button className="command" disabled={!!busy} aria-pressed={kind === 'folder'} onClick={() => open('folder')}><FolderPlus aria-hidden="true" />Nuova cartella</button>
      <button className="command" disabled={!!busy} onClick={() => void upload(false)} title="Oppure trascina i file nella finestra"><Upload aria-hidden="true" />Carica file</button>
      <button className="command" disabled={!!busy} onClick={() => void upload(true)}><FolderUp aria-hidden="true" />Carica cartella</button>
      <span className="separator" />
      <button className="command" disabled={!!busy || !files.length} onClick={download}
        title={files.length > 1 ? `Scarica i ${files.length} file selezionati, uno dopo l’altro` : undefined}><Download aria-hidden="true" />Scarica</button>
      <button className="command" disabled={!!busy || !file} onClick={() => file && void live.send(openCommand(file.id))}
        title="Salva il file nella cartella dei download e lo apre da lì; se c'è già e non è cambiato, apre quello"><ExternalLink aria-hidden="true" />Apri</button>
      <span className="separator" />
      <button className="command icon-only" disabled={!!busy || !single} onClick={startRename} data-tip="Rinomina (F2)"><PencilLine aria-hidden="true" /><span className="sr-only">Rinomina</span></button>
      <button className="command icon-only" disabled={!!busy || !targets.length} onClick={trash} data-tip="Elimina (Canc)"><Trash2 aria-hidden="true" /><span className="sr-only">Elimina</span></button>
      <span className="separator" />
      <button className="command" disabled={!!busy} onClick={() => void exportAll()}><Share2 aria-hidden="true" />Esporta</button>
    </Commands>
    {field && <form className="flyout" onSubmit={submit}>
      <label>{field.label}
        <input value={value} onChange={(event) => setValue(event.target.value)} placeholder={field.placeholder} spellCheck={false} maxLength={1024} autoFocus />
      </label>
      {kind === 'folder' && <p className="hint">Dentro «{folder.name}».</p>}
      <div className="actions">
        <button className="action primary" disabled={!!busy || !value.trim()}>{field.submit}</button>
        <button type="button" className="action" onClick={() => setKind(null)}>Annulla</button>
      </div>
    </form>}
    <Status live={live} />
  </>;
}

/** Trash view: restores the selected entry to its original folder and name. */
export function TrashBar({ live, selected, many = [], empty }: { live: Live; selected: Entry | undefined; many?: Entry[]; empty: boolean }) {
  const busy = blocking(live);
  const targets = many.length ? many : selected ? [selected] : [];
  // Permanent deletion cannot be undone: it always asks first.
  const [confirm, setConfirm] = useState<{ nodes: string[] | null; name: string | null; folder: boolean } | null>(null);
  const ask = (chosen: Entry[] | null) => setConfirm(chosen
    ? {
      nodes: chosen.map((entry) => entry.id),
      name: chosen.length === 1 ? chosen[0].name : `${chosen.length} elementi selezionati`,
      folder: chosen.some((entry) => entry.kind === 'folder'),
    }
    : { nodes: null, name: null, folder: false });
  // Permanent deletion exists only to free space on Telegram: without the
  // setting the trash keeps everything restorable and offers only Ripristina.
  const purging = purgeRemote();
  // One line in the command row: the name shortens, the warning stays.
  const detail = 'Gli elementi escono dall’archivio e i loro file vengono cancellati anche dal canale Telegram: non si possono più recuperare, nemmeno ricostruendo l’archivio.';
  if (confirm && purging) return <div className="confirm-bar" role="alertdialog" aria-label="Conferma eliminazione definitiva" title={detail}>
    <p>{confirm.name !== null ? <>
      <strong>Eliminare per sempre&nbsp;</strong>
      <span className="confirm-name">{confirm.nodes && confirm.nodes.length > 1 ? confirm.name : `«${confirm.name}»`}{confirm.folder ? (confirm.nodes && confirm.nodes.length > 1 ? ', cartelle comprese' : ' e il suo contenuto') : ''}</span>
      <span className="confirm-note">?&nbsp;</span>
    </> : <strong>Svuotare il cestino per sempre?&nbsp;</strong>}
      <span className="confirm-note">Anche da Telegram, senza recupero.</span></p>
    <div className="actions">
      <button className="action danger" autoFocus onClick={() => {
        void live.send(confirm.nodes ? { command: 'purge', nodes: confirm.nodes, delete_remote: true } : { command: 'purge', delete_remote: true });
        setConfirm(null);
      }}>Elimina definitivamente</button>
      <button className="action" onClick={() => setConfirm(null)}>Annulla</button>
    </div>
  </div>;
  return <>
    <Commands label="Comandi del cestino">
      <button className="command" disabled={!!busy || !targets.length} onClick={() => void live.send({ command: 'restore', nodes: targets.map((entry) => entry.id) })}
        title="Rimette gli elementi nella cartella e con il nome originali; non sovrascrive mai.">
        <RotateCcw aria-hidden="true" />Ripristina
      </button>
      {purging && <>
        <button className="command danger" disabled={!!busy || !targets.length} onClick={() => ask(targets)}
          title="Cancella l’elemento per sempre, anche dal canale Telegram. Chiede conferma.">
          <XCircle aria-hidden="true" />Elimina definitivamente
        </button>
        <button className="command danger" disabled={!!busy || empty} onClick={() => ask(null)}
          title="Cancella per sempre tutto il contenuto del cestino, anche dal canale Telegram. Chiede conferma.">
          <Trash2 aria-hidden="true" />Svuota cestino
        </button>
      </>}
    </Commands>
    <Status live={live} />
  </>;
}
