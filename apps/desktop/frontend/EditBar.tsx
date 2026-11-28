import { ExternalLink, FolderPlus, PencilLine, RotateCcw, Share2, Trash2, Upload } from 'lucide-react';
import { useEffect, useState, type FormEvent } from 'react';
import type { Entry, Folder } from './demo';
import { labels, offline, type Command, type Live } from './live';

type Kind = 'import' | 'folder' | 'rename' | 'export';

const fields: Record<Kind, { label: string; placeholder: string; submit: string }> = {
  import: { label: 'Cartella da importare qui (percorso completo)', placeholder: 'C:\\Users\\…\\Documenti', submit: 'Importa' },
  folder: { label: 'Nome della nuova cartella', placeholder: 'Nuova cartella', submit: 'Crea' },
  rename: { label: 'Nuovo nome', placeholder: '', submit: 'Rinomina' },
  export: { label: 'Cartella in cui esportare l’intero vault (percorso completo)', placeholder: 'D:\\Backup', submit: 'Esporta' },
};

const edits = new Set(['import_folder', 'create_folder', 'rename', 'move', 'trash', 'restore', 'export_vault', 'open_file', 'background_drain']);

function typing(target: EventTarget | null) {
  return target instanceof HTMLElement && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName));
}

function Status({ live }: { live: Live }) {
  const busy = live.status?.snapshot?.busy ?? null;
  const pending = live.status?.snapshot?.pending_operations ?? 0;
  const jobs = live.status?.snapshot?.interrupted_jobs ?? 0;
  const last = live.results.find((item) => edits.has(item.command));
  return <>
    {offline(live) && <p className="offline-banner" role="alert">Telegram non è raggiungibile. Le modifiche sono sospese finché la connessione non torna; la vista mostra il catalogo confermato.</p>}
    {(pending > 0 || jobs > 0) && !busy && <div className="pending-banner">
      <span>
        {pending > 0 && <>{pending === 1 ? '1 modifica locale' : `${pending} modifiche locali`} in attesa di conferma sul canale; non fanno ancora parte del catalogo mostrato. </>}
        {jobs > 0 && <>{jobs === 1 ? '1 cestino o ripristino di cartella' : `${jobs} cestini o ripristini di cartelle`} da riprendere. </>}
        GramVault li completa da solo appena può.
      </span>
      <button className="action" disabled={offline(live)} onClick={() => void live.send({ command: 'drain_uploads' })}>Completa ora</button>
    </div>}
    <p className="edit-status" role="status" aria-live="polite">
    {busy ? `In corso: ${labels[busy] ?? busy}… Le modifiche compaiono quando Telegram le conferma.`
      : live.notice ?? (last ? `${labels[last.command] ?? last.command}: ${last.ok ? (last.command === 'open_file' ? 'copia aperta' : 'confermato sul canale') : last.error ?? 'non riuscito'}` : '')}
    </p>
  </>;
}

/**
 * Explorer actions on the open vault. The target folder or file is captured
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
    setKind(next);
    setConfirmTrash(null);
    setValue(next === 'rename' && selected ? selected.name : '');
  }

  function command(): Command | null {
    const text = value.trim();
    if (!text) return null;
    switch (kind) {
      case 'import': return { command: 'import_folder', source: text, parent: folder.id };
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
      if (busy || !selected || typing(event.target)) return;
      if (event.key === 'F2') { event.preventDefault(); open('rename'); }
      else if (event.key === 'Delete') { event.preventDefault(); trash(); }
    }
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });

  const field = kind ? fields[kind] : null;
  return <div className="edit-bar">
    <div className="actions" aria-label="Azioni sui file">
      <button className="action primary" disabled={!!busy} onClick={() => open('import')}><Upload aria-hidden="true" />Importa</button>
      <button className="action" disabled={!!busy} onClick={() => open('folder')}><FolderPlus aria-hidden="true" />Nuova cartella</button>
      <button className="action" disabled={!!busy || !selected} onClick={() => open('rename')}><PencilLine aria-hidden="true" />Rinomina</button>
      <button className={confirmTrash && confirmTrash === selected?.id ? 'action danger' : 'action'} disabled={!!busy || !selected} onClick={trash}>
        <Trash2 aria-hidden="true" />{confirmTrash && confirmTrash === selected?.id ? 'Conferma cestino' : 'Cestino'}
      </button>
      <button className="action" disabled={!!busy || selected?.kind !== 'file'} onClick={() => selected && void live.send({ command: 'open_file', node: selected.id })}><ExternalLink aria-hidden="true" />Apri</button>
      <button className="action" disabled={!!busy} onClick={() => open('export')}><Share2 aria-hidden="true" />Esporta</button>
    </div>
    {field && <form className="edit-form" onSubmit={submit}>
      <label>{field.label}
        <input value={value} onChange={(event) => setValue(event.target.value)} placeholder={field.placeholder} spellCheck={false} maxLength={1024} autoFocus />
      </label>
      <div className="actions">
        <button className="action primary" disabled={!!busy || !value.trim()}>{field.submit}</button>
        <button type="button" className="action" onClick={() => setKind(null)}>Annulla</button>
      </div>
      {kind === 'import' && <p className="hint">Verrà creata una cartella dentro «{folder.name}».</p>}
    </form>}
    <Status live={live} />
  </div>;
}

/** Trash view: restores the selected node to its original folder and name. */
export function TrashBar({ live, selected }: { live: Live; selected: Entry | undefined }) {
  const busy = live.status?.snapshot?.busy ?? (offline(live) ? 'offline' : null);
  return <div className="edit-bar">
    <div className="actions" aria-label="Azioni sul cestino">
      <button className="action primary" disabled={!!busy || !selected} onClick={() => selected && void live.send({ command: 'restore', node: selected.id })}>
        <RotateCcw aria-hidden="true" />Ripristina
      </button>
    </div>
    <p className="hint">Il ripristino rimette l’elemento nella cartella e con il nome originali. Se lì c’è già un elemento con lo stesso nome, l’operazione viene rifiutata senza sovrascrivere.</p>
    <Status live={live} />
  </div>;
}
