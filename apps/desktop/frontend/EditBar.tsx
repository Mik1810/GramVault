import { Download, ExternalLink, FolderPlus, PencilLine, RotateCcw, Share2, Trash2, Upload } from 'lucide-react';
import { useEffect, useState, type FormEvent } from 'react';
import type { Entry, Folder } from './demo';
import { labels, offline, type Command, type Finished, type Live } from './live';

type Kind = 'upload' | 'folder' | 'rename' | 'export';

const fields: Record<Kind, { label: string; placeholder: string; submit: string; hint?: string }> = {
  upload: {
    label: 'Percorso di una cartella da caricare', placeholder: 'C:\\Users\\…\\Documenti', submit: 'Carica',
    hint: 'Più semplice: trascina file o cartelle da Esplora file direttamente in questa finestra.',
  },
  folder: { label: 'Nome della nuova cartella', placeholder: 'Nuova cartella', submit: 'Crea' },
  rename: { label: 'Nuovo nome', placeholder: '', submit: 'Rinomina' },
  export: { label: 'Cartella in cui esportare l’intero vault', placeholder: 'D:\\Backup', submit: 'Esporta' },
};

const edits = new Set(['import_folder', 'import_paths', 'download_file', 'create_folder', 'rename', 'move', 'trash', 'restore', 'export_vault', 'open_file', 'background_drain']);

function typing(target: EventTarget | null) {
  return target instanceof HTMLElement && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName));
}

/** One line for the outcome of the last command, in the user's words. */
function outcome(item: Finished): string {
  const title = labels[item.command] ?? item.command;
  if (!item.ok) return `${title} non riuscito: ${item.error ?? 'errore sconosciuto'}`;
  const result = (item.result ?? {}) as { name?: string; files?: number; folders?: number; skipped?: unknown[] };
  switch (item.command) {
    case 'download_file': return `Salvato in Download: ${result.name ?? 'file'}`;
    case 'open_file': return 'Copia aperta con l’app predefinita';
    case 'import_paths': {
      const parts = [];
      if (result.files) parts.push(result.files === 1 ? '1 file' : `${result.files} file`);
      if (result.folders) parts.push(result.folders === 1 ? '1 cartella' : `${result.folders} cartelle`);
      const skipped = result.skipped?.length ?? 0;
      return `Caricati sul canale: ${parts.join(' e ') || 'niente'}${skipped ? ` · ${skipped} saltati (nome già presente o non leggibili)` : ''}`;
    }
    default: return `${title}: confermato sul canale`;
  }
}

/** Offline notice, pending work and the last outcome, as a small toast. */
function Status({ live }: { live: Live }) {
  const busy = live.status?.snapshot?.busy ?? null;
  const pending = live.status?.snapshot?.pending_operations ?? 0;
  const jobs = live.status?.snapshot?.interrupted_jobs ?? 0;
  const last = live.results.find((item) => edits.has(item.command));
  const [hidden, setHidden] = useState<Finished | null>(null);
  const message = offline(live) ? 'Telegram non è raggiungibile: le modifiche riprendono quando torna la connessione.'
    : busy ? `${labels[busy] ?? busy} in corso… Il risultato compare quando Telegram conferma.`
      : live.notice ?? (pending > 0 || jobs > 0 ? `${pending + jobs} modifiche in attesa di conferma: GramVault le completa da solo.`
        : last && last !== hidden ? outcome(last) : null);
  if (!message) return null;
  const failed = offline(live) || (!busy && !live.notice && last && !last.ok && last !== hidden);
  return <div className={`toast${failed ? ' failed' : ''}`} role="status" aria-live="polite">
    <span>{message}</span>
    {!busy && last && message === outcome(last) && <button className="link-button" onClick={() => setHidden(last)}>Chiudi</button>}
  </div>;
}

/**
 * Explorer commands on the open vault. The target folder or file is captured
 * when the command is sent, so navigating afterwards never changes it. Each
 * command finishes only after its event is confirmed on the channel.
 */
export function EditBar({ live, folder, selected }: { live: Live; folder: Folder; selected: Entry | undefined }) {
  const [kind, setKind] = useState<Kind | null>(null);
  const [value, setValue] = useState('');
  const [confirmTrash, setConfirmTrash] = useState<string | null>(null);
  // Offline counts as busy for edits: nothing would be confirmed.
  const busy = live.status?.snapshot?.busy ?? (offline(live) ? 'offline' : null);

  function open(next: Kind) {
    setKind((current) => current === next ? null : next);
    setConfirmTrash(null);
    setValue(next === 'rename' && selected ? selected.name : '');
  }

  function command(): Command | null {
    const text = value.trim();
    if (!text) return null;
    switch (kind) {
      case 'upload': return { command: 'import_paths', paths: [text], parent: folder.id };
      case 'folder': return { command: 'create_folder', parent: folder.id, name: text };
      case 'rename': return selected ? { command: 'rename', node: selected.id, name: text } : null;
      case 'export': return { command: 'export_vault', destination: text };
      default: return null;
    }
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    const next = command();
    if (next) void live.send(next).then((queued) => { if (queued) { setKind(null); setValue(''); } });
  }

  function trash() {
    if (!selected) return;
    if (confirmTrash !== selected.id) { setConfirmTrash(selected.id); setKind(null); return; }
    setConfirmTrash(null);
    void live.send({ command: 'trash', node: selected.id });
  }

  // F2 renames and Canc trashes the selected entry, outside text fields.
  useEffect(() => {
    function key(event: KeyboardEvent) {
      if (event.key === 'Escape') { setKind(null); setConfirmTrash(null); return; }
      if (busy || !selected || typing(event.target)) return;
      if (event.key === 'F2') { event.preventDefault(); open('rename'); }
      else if (event.key === 'Delete') { event.preventDefault(); trash(); }
    }
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });

  const field = kind ? fields[kind] : null;
  const file = selected?.kind === 'file' ? selected : undefined;
  const confirming = !!selected && confirmTrash === selected.id;
  return <>
    <div className="commands" aria-label="Comandi">
      <button className="command" disabled={!!busy} aria-pressed={kind === 'folder'} onClick={() => open('folder')}><FolderPlus aria-hidden="true" />Nuova cartella</button>
      <button className="command" disabled={!!busy} aria-pressed={kind === 'upload'} onClick={() => open('upload')}><Upload aria-hidden="true" />Carica</button>
      <span className="separator" />
      <button className="command" disabled={!!busy || !file} onClick={() => file && void live.send({ command: 'download_file', node: file.id })}><Download aria-hidden="true" />Scarica</button>
      <button className="command" disabled={!!busy || !file} onClick={() => file && void live.send({ command: 'open_file', node: file.id })}><ExternalLink aria-hidden="true" />Apri</button>
      <span className="separator" />
      <button className="command" disabled={!!busy || !selected} aria-pressed={kind === 'rename'} onClick={() => open('rename')}><PencilLine aria-hidden="true" />Rinomina</button>
      <button className={`command${confirming ? ' danger' : ''}`} disabled={!!busy || !selected} onClick={trash}>
        <Trash2 aria-hidden="true" />{confirming ? 'Conferma eliminazione' : 'Elimina'}
      </button>
      <span className="separator" />
      <button className="command" disabled={!!busy} aria-pressed={kind === 'export'} onClick={() => open('export')}><Share2 aria-hidden="true" />Esporta tutto</button>
    </div>
    {field && <form className="flyout" onSubmit={submit}>
      <label>{field.label}
        <input value={value} onChange={(event) => setValue(event.target.value)} placeholder={field.placeholder} spellCheck={false} maxLength={1024} autoFocus />
      </label>
      {field.hint && <p className="hint">{field.hint}</p>}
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
export function TrashBar({ live, selected }: { live: Live; selected: Entry | undefined }) {
  const busy = live.status?.snapshot?.busy ?? (offline(live) ? 'offline' : null);
  return <>
    <div className="commands" aria-label="Comandi del cestino">
      <button className="command" disabled={!!busy || !selected} onClick={() => selected && void live.send({ command: 'restore', node: selected.id })}
        title="Rimette l’elemento nella cartella e con il nome originali; non sovrascrive mai.">
        <RotateCcw aria-hidden="true" />Ripristina
      </button>
    </div>
    <Status live={live} />
  </>;
}
