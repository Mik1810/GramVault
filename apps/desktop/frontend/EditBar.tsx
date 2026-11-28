import { FolderPlus, PencilLine, Share2, Trash2, Upload } from 'lucide-react';
import { useState, type FormEvent } from 'react';
import type { FileEntry, Folder } from './demo';
import { labels, type Command, type Live } from './live';

type Kind = 'import' | 'folder' | 'rename' | 'export';

const fields: Record<Kind, { label: string; placeholder: string; submit: string }> = {
  import: { label: 'Cartella da importare qui (percorso completo)', placeholder: 'C:\\Users\\…\\Documenti', submit: 'Importa' },
  folder: { label: 'Nome della nuova cartella', placeholder: 'Nuova cartella', submit: 'Crea' },
  rename: { label: 'Nuovo nome', placeholder: '', submit: 'Rinomina' },
  export: { label: 'Cartella in cui esportare l’intero vault (percorso completo)', placeholder: 'D:\\Backup', submit: 'Esporta' },
};

const edits = new Set(['import_folder', 'create_folder', 'rename', 'trash', 'export_vault']);

/**
 * Explorer actions on the open vault. The target folder or file is captured
 * when the command is sent, so navigating afterwards never changes it. Each
 * command finishes only after its event is confirmed on the channel.
 */
export function EditBar({ live, folder, selected }: { live: Live; folder: Folder; selected: FileEntry | undefined }) {
  const [kind, setKind] = useState<Kind | null>(null);
  const [value, setValue] = useState('');
  const [confirmTrash, setConfirmTrash] = useState<string | null>(null);
  const busy = live.status?.snapshot?.busy ?? null;
  const last = live.results.find((item) => edits.has(item.command));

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

  const field = kind ? fields[kind] : null;
  return <div className="edit-bar">
    <div className="actions" aria-label="Azioni sui file">
      <button className="action primary" disabled={!!busy} onClick={() => open('import')}><Upload aria-hidden="true" />Importa</button>
      <button className="action" disabled={!!busy} onClick={() => open('folder')}><FolderPlus aria-hidden="true" />Nuova cartella</button>
      <button className="action" disabled={!!busy || !selected} onClick={() => open('rename')}><PencilLine aria-hidden="true" />Rinomina</button>
      <button className={confirmTrash && confirmTrash === selected?.id ? 'action danger' : 'action'} disabled={!!busy || !selected} onClick={trash}>
        <Trash2 aria-hidden="true" />{confirmTrash && confirmTrash === selected?.id ? 'Conferma cestino' : 'Cestino'}
      </button>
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
    <p className="edit-status" role="status" aria-live="polite">
      {busy ? `In corso: ${labels[busy] ?? busy}… Le modifiche compaiono quando Telegram le conferma.`
        : live.notice ?? (last ? `${labels[last.command] ?? last.command}: ${last.ok ? 'confermato sul canale' : last.error ?? 'non riuscito'}` : '')}
    </p>
  </div>;
}
