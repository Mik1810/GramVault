import {
  ArrowDown, ArrowLeft, ArrowUp, ArrowUpDown, Box, CheckCircle2, ChevronDown, ChevronRight,
  Clock3, Download, File, FileArchive, FileText, Folder as FolderIcon, FolderOpen, FolderPlus,
  History, Search, Share2, Trash2, Upload, X,
} from 'lucide-react';
import { useState } from 'react';
import { type DemoFile, type Entry, type Folder, folderEntries, folderPath, rootFolder } from './demo';

const collator = new Intl.Collator('it', { numeric: true, sensitivity: 'base' });
const date = new Intl.DateTimeFormat('it-IT', { dateStyle: 'short', timeStyle: 'short', timeZone: 'UTC' });
const quantity = new Intl.NumberFormat('it-IT', { maximumFractionDigits: 1 });

function size(bytes: number): string {
  if (bytes >= 1_000_000) return `${quantity.format(bytes / 1_000_000)} MB`;
  if (bytes >= 1_000) return `${quantity.format(bytes / 1_000)} KB`;
  return `${bytes} B`;
}

function EntryIcon({ entry }: { entry: Entry }) {
  if (entry.kind === 'folder') return <FolderIcon className="entry-icon folder-icon" aria-hidden="true" />;
  const ext = entry.name.split('.').at(-1);
  if (ext === 'zip') return <FileArchive className="entry-icon archive-icon" aria-hidden="true" />;
  return <FileText className={`entry-icon ${ext === 'pdf' ? 'pdf-icon' : ''}`} aria-hidden="true" />;
}

function FileStatus({ status }: { status: DemoFile['status'] }) {
  return status === 'verified'
    ? <span className="state verified"><CheckCircle2 aria-hidden="true" />Verificato</span>
    : <span className="state pending"><Clock3 aria-hidden="true" />In attesa</span>;
}

type TreeProps = {
  folder: Folder;
  active: string;
  expanded: ReadonlySet<string>;
  navigate: (id: string) => void;
  toggle: (id: string) => void;
};

function FolderBranch({ folder, ...tree }: TreeProps) {
  const branches = folderEntries(folder.id).filter((entry) => entry.kind === 'folder');
  const isOpen = tree.expanded.has(folder.id);
  const ExpandIcon = isOpen ? ChevronDown : ChevronRight;
  return (
    <li>
      <div className="tree-row" data-active={tree.active === folder.id}>
        {branches.length > 0 ? (
          <button className="tree-toggle" aria-label={`${isOpen ? 'Comprimi' : 'Espandi'} ${folder.name}`} aria-expanded={isOpen} onClick={() => tree.toggle(folder.id)}>
            <ExpandIcon aria-hidden="true" />
          </button>
        ) : <span className="tree-spacer" />}
        <button className="tree-location" aria-current={tree.active === folder.id ? 'location' : undefined} onClick={() => tree.navigate(folder.id)}>
          <EntryIcon entry={folder} /><span>{folder.name}</span>
        </button>
      </div>
      {branches.length > 0 && isOpen && <ul>{branches.map((branch) => <FolderBranch key={branch.id} folder={branch} {...tree} />)}</ul>}
    </li>
  );
}

function Details({ file, clear }: { file: DemoFile | undefined; clear: () => void }) {
  return (
    <aside className="details" aria-label="Dettagli del file">
      {file ? <>
        <div className="detail-top">
          <EntryIcon entry={file} />
          <button className="icon-button" aria-label="Deseleziona file" onClick={clear}><X aria-hidden="true" /></button>
        </div>
        <h2>{file.name}</h2>
        <dl>
          <div><dt>Dimensione</dt><dd>{size(file.bytes)}</dd></div>
          <div><dt>Versione</dt><dd>{file.version}</dd></div>
          <div><dt>Integrità</dt><dd><FileStatus status={file.status} /></dd></div>
        </dl>
        <button className="action download" disabled><Download aria-hidden="true" />Scarica</button>
      </> : <div className="detail-empty"><File aria-hidden="true" /><h2>Nessun file selezionato</h2><p>Seleziona un file per vederne i dettagli.</p></div>}
    </aside>
  );
}

export function App() {
  const [folderId, setFolderId] = useState('uni');
  const [selectedId, setSelectedId] = useState<string | null>('algorithms');
  const [expanded, setExpanded] = useState(() => new Set(['root', 'docs']));
  const [query, setQuery] = useState('');
  const [ascending, setAscending] = useState(true);
  const path = folderPath(folderId);
  const current = path.at(-1) ?? rootFolder;
  const entries = folderEntries(current.id);
  const prefix = query.trim().normalize('NFC').toLocaleLowerCase('it');
  const shown = entries.filter((entry) => entry.name.normalize('NFC').toLocaleLowerCase('it').startsWith(prefix)).sort((left, right) => {
    if (left.kind !== right.kind) return left.kind === 'folder' ? -1 : 1;
    return collator.compare(left.name, right.name) * (ascending ? 1 : -1);
  });
  const selected = shown.find((entry): entry is DemoFile => entry.id === selectedId && entry.kind === 'file');

  function navigate(id: string) {
    setFolderId(id);
    setSelectedId(null);
    setQuery('');
    setExpanded((previous) => new Set([...previous, ...folderPath(id).slice(0, -1).map((folder) => folder.id)]));
  }

  function toggle(id: string) {
    setExpanded((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  const SortIcon = ascending ? ArrowUp : ArrowDown;
  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand"><Box aria-hidden="true" /><strong>GramVault</strong></div>
        <div className="section-label">Archivio personale</div>
        <nav className="sections" aria-label="Sezioni">
          <button aria-current="page" onClick={() => navigate(rootFolder.id)}><FolderIcon aria-hidden="true" />Esplora file</button>
          <button disabled><ArrowUpDown aria-hidden="true" />Trasferimenti</button>
          <button disabled><History aria-hidden="true" />Ripristino</button>
        </nav>
        <nav className="folder-nav" aria-label="Cartelle">
          <ul><FolderBranch folder={rootFolder} active={current.id} expanded={expanded} navigate={navigate} toggle={toggle} /></ul>
          <button className="trash" disabled><Trash2 aria-hidden="true" />Cestino</button>
        </nav>
        <div className="demo-indicator"><span /> Archivio dimostrativo</div>
      </aside>

      <main className="workspace" aria-label="Esplora file">
        <header className="topbar">
          <button className="icon-button" aria-label="Cartella superiore" disabled={!current.parentId} onClick={() => current.parentId && navigate(current.parentId)}><ArrowLeft aria-hidden="true" /></button>
          <nav className="breadcrumbs" aria-label="Percorso">
            {path.map((folder, index) => <span key={folder.id}>
              {index > 0 && <ChevronRight aria-hidden="true" />}
              {folder.id === current.id ? <h1 aria-current="location">{folder.name}</h1> : <button onClick={() => navigate(folder.id)}>{folder.name}</button>}
            </span>)}
          </nav>
          <label className="search">
            <Search aria-hidden="true" />
            <input type="search" aria-label={`Cerca in ${current.name}`} placeholder={`Cerca in ${current.name}`} value={query} onChange={(event) => { setQuery(event.target.value); setSelectedId(null); }} />
          </label>
        </header>

        <div className="content">
          <section className="file-pane" aria-label="Contenuto cartella">
            <div className="actions" aria-label="Azioni sui file">
              <button className="action primary" disabled><Upload aria-hidden="true" />Importa</button>
              <button className="action" disabled><FolderPlus aria-hidden="true" />Nuova cartella</button>
              <button className="action" disabled><Share2 aria-hidden="true" />Esporta</button>
            </div>
            <div className="table-frame">
              <table>
                <thead><tr>
                  <th scope="col" aria-sort={ascending ? 'ascending' : 'descending'}><button className="sort" onClick={() => setAscending(!ascending)}>Nome <SortIcon aria-hidden="true" /></button></th>
                  <th scope="col">Dimensione</th><th scope="col">Modificato</th><th scope="col">Stato</th>
                </tr></thead>
                <tbody>
                  {shown.map((entry) => <tr key={entry.id} data-selected={entry.id === selected?.id}>
                    <td><button className="entry-name" aria-pressed={entry.kind === 'file' ? entry.id === selected?.id : undefined} onClick={() => entry.kind === 'folder' ? navigate(entry.id) : setSelectedId(entry.id)}>
                      <EntryIcon entry={entry} /><span>{entry.name}</span>
                    </button></td>
                    <td>{entry.kind === 'file' ? size(entry.bytes) : '—'}</td>
                    <td>{date.format(new Date(entry.modified)).replace(', ', ' ')}</td>
                    <td>{entry.kind === 'file' ? <FileStatus status={entry.status} /> : '—'}</td>
                  </tr>)}
                </tbody>
              </table>
              {shown.length === 0 && <div className="table-empty"><FolderOpen aria-hidden="true" /><p>{prefix ? 'Nessun risultato' : 'Questa cartella è vuota'}</p></div>}
            </div>
          </section>
          <Details file={selected} clear={() => setSelectedId(null)} />
        </div>
        <footer className="statusbar" aria-live="polite">{shown.length} {shown.length === 1 ? 'elemento' : 'elementi'}{selected && ' · 1 selezionato'}</footer>
      </main>
    </div>
  );
}
