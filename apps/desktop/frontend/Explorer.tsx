import {
  ArrowDown, ArrowLeft, ArrowUp, ArrowUpDown, Box, CheckCircle2, ChevronDown, ChevronRight,
  Clock3, Download, File, FileArchive, FileText, Folder as FolderIcon, FolderOpen, FolderPlus,
  History, Search, Share2, Trash2, Upload, X,
} from 'lucide-react';
import type { DragEvent, ReactNode } from 'react';
import type { Entry, FileEntry, Folder } from './demo';

const date = new Intl.DateTimeFormat('it-IT', { dateStyle: 'short', timeStyle: 'short', timeZone: 'UTC' });
const quantity = new Intl.NumberFormat('it-IT', { maximumFractionDigits: 1 });

function size(bytes: FileEntry['bytes']): string {
  if (bytes === null) return '—';
  const count = BigInt(bytes);
  for (const [unit, divisor] of [['EB', 10n ** 18n], ['PB', 10n ** 15n], ['TB', 10n ** 12n], ['GB', 10n ** 9n], ['MB', 10n ** 6n], ['KB', 10n ** 3n]] as const) {
    if (count >= divisor) return `${quantity.format(Number((count * 10n + divisor / 2n) / divisor) / 10)} ${unit}`;
  }
  return `${quantity.format(count)} B`;
}

function EntryIcon({ entry }: { entry: Entry }) {
  if (entry.kind === 'folder') return <FolderIcon className="entry-icon folder-icon" aria-hidden="true" />;
  const ext = entry.name.split('.').at(-1);
  if (ext === 'zip') return <FileArchive className="entry-icon archive-icon" aria-hidden="true" />;
  return <FileText className={`entry-icon ${ext === 'pdf' ? 'pdf-icon' : ''}`} aria-hidden="true" />;
}

function FileStatus({ status }: { status: FileEntry['status'] }) {
  const labels = {
    verified: 'Verificato', pending: 'In attesa', available: 'Disponibile',
    unknown: 'Da verificare', inaccessible: 'Inaccessibile', missing: 'Mancante',
  };
  const positive = status === 'verified' || status === 'available';
  const Icon = positive ? CheckCircle2 : Clock3;
  return <span className={`state ${positive ? 'verified' : 'pending'}`}><Icon aria-hidden="true" />{labels[status]}</span>;
}

const NODE = 'application/x-gramvault-node';
type Move = (node: string, parent: string) => void;

/** Drop target for a dragged entry: the core still checks cycles and names. */
function dropOn(folder: string, moveTo?: Move) {
  if (!moveTo) return {};
  return {
    onDragOver: (event: DragEvent) => {
      if (!event.dataTransfer.types.includes(NODE)) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = 'move';
    },
    onDrop: (event: DragEvent) => {
      const node = event.dataTransfer.getData(NODE);
      if (!node) return;
      event.preventDefault();
      if (node !== folder) moveTo(node, folder);
    },
  };
}

type TreeProps = {
  folder: Folder;
  moveTo?: Move;
  active: string;
  expanded: ReadonlySet<string>;
  navigate: (id: string) => void;
  toggle: (id: string) => void;
  folders: (id: string) => readonly Folder[];
};

function FolderBranch({ folder, ...tree }: TreeProps) {
  const branches = tree.folders(folder.id);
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
        <button className="tree-location" aria-current={tree.active === folder.id ? 'location' : undefined} onClick={() => tree.navigate(folder.id)} {...dropOn(folder.id, tree.moveTo)}>
          <EntryIcon entry={folder} /><span>{folder.name}</span>
        </button>
      </div>
      {branches.length > 0 && isOpen && <ul>{branches.map((branch) => <FolderBranch key={branch.id} folder={branch} {...tree} />)}</ul>}
    </li>
  );
}

function Details({ file, clear, locate }: { file: FileEntry | undefined; clear: () => void; locate?: () => void }) {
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
          {'version' in file ? <div><dt>Versione</dt><dd>{file.version}</dd></div> : <>
            <div><dt>Revisione</dt><dd>{file.revision}</dd></div>
            <div><dt>Versione corrente</dt><dd title={file.versionId ?? undefined}>{file.versionId?.slice(0, 8) ?? '—'}</dd></div>
          </>}
          <div><dt>{'version' in file ? 'Integrità' : 'Disponibilità'}</dt><dd><FileStatus status={file.status} /></dd></div>
        </dl>
        {locate && <button className="action download" onClick={locate}><FolderOpen aria-hidden="true" />Vai alla cartella</button>}
        <button className="action download" disabled><Download aria-hidden="true" />Scarica</button>
      </> : <div className="detail-empty"><File aria-hidden="true" /><h2>Nessun file selezionato</h2><p>Seleziona un file per vederne i dettagli.</p></div>}
    </aside>
  );
}

type ExplorerProps = Omit<TreeProps, 'active' | 'folder'> & {
  path: readonly Folder[];
  shown: readonly Entry[];
  selectedId: string | null;
  select: (id: string | null) => void;
  query: string;
  search: (query: string) => void;
  ascending?: boolean;
  sort?: () => void;
  live?: boolean;
  switchArchive?: () => void;
  next?: () => void;
  first?: () => void;
  reload?: () => void;
  loading?: boolean;
  error?: string | null;
  /** Replaces the disabled demo actions when the vault can be edited. */
  editor?: ReactNode;
  /** Status line shown in the sidebar instead of the read-only label. */
  mode?: string;
  /** Opens the trash view; the sidebar button stays disabled without it. */
  openTrash?: () => void;
  /** In the trash, rows (folders too) are selected instead of opened. */
  trashView?: boolean;
  /** Double click on a file. */
  activate?: (id: string) => void;
  /** Opens the advanced settings (session, channel, maintenance). */
  settings?: () => void;
};

export function Explorer({ path, shown, selectedId, select, query, search, ascending = true, sort, live, switchArchive, next, first, reload, loading, error, editor, mode, openTrash, trashView, activate, settings, ...tree }: ExplorerProps) {
  const current = path.at(-1)!;
  const root = path[0];
  const selected = shown.find((entry): entry is FileEntry => entry.id === selectedId && entry.kind === 'file');
  const picked = (entry: Entry) => entry.id === selectedId;
  const moveTo = trashView ? undefined : tree.moveTo;
  function open(entry: Entry) {
    if (trashView) return;
    if (entry.kind === 'folder') navigate(entry.id);
    else activate?.(entry.id);
  }
  const navigate = tree.navigate;
  const searchLabel = live ? 'Cerca nell’archivio' : `Cerca in ${current.name}`;
  const SortIcon = ascending ? ArrowUp : ArrowDown;
  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand"><Box aria-hidden="true" /><strong>GramVault</strong></div>
        <div className="section-label">Archivio personale</div>
        <nav className="sections" aria-label="Sezioni">
          <button aria-current={trashView ? undefined : 'page'} onClick={() => navigate(root.id)}><FolderIcon aria-hidden="true" />Esplora file</button>
          <button disabled><ArrowUpDown aria-hidden="true" />Trasferimenti</button>
          <button disabled><History aria-hidden="true" />Ripristino</button>
        </nav>
        <nav className="folder-nav" aria-label="Cartelle">
          <ul><FolderBranch folder={root} active={current.id} {...tree} moveTo={moveTo} /></ul>
          <button className="trash" disabled={!openTrash} aria-current={trashView ? 'page' : undefined} onClick={openTrash}><Trash2 aria-hidden="true" />Cestino</button>
        </nav>
        <div className="demo-indicator"><span /> {mode ?? (live ? 'Catalogo locale · sola lettura' : 'Archivio dimostrativo')}</div>
        {settings && <button className="switch-archive" onClick={settings}>Impostazioni</button>}
        {switchArchive && <button className="switch-archive" onClick={switchArchive}>Cambia archivio</button>}
      </aside>

      <main className="workspace" aria-label="Esplora file">
        <header className="topbar">
          <button className="icon-button" aria-label="Cartella superiore" disabled={!current.parentId} onClick={() => current.parentId && navigate(current.parentId)}><ArrowLeft aria-hidden="true" /></button>
          <nav className="breadcrumbs" aria-label="Percorso">
            {path.map((folder, index) => <span key={folder.id}>
              {index > 0 && <ChevronRight aria-hidden="true" />}
              {folder.id === current.id ? <h1 aria-current="location">{folder.name}</h1> : <button onClick={() => navigate(folder.id)} {...dropOn(folder.id, moveTo)}>{folder.name}</button>}
            </span>)}
          </nav>
          <label className="search">
            <Search aria-hidden="true" />
            <input type="search" aria-label={searchLabel} placeholder={searchLabel} value={query} maxLength={live ? 250 : undefined} onChange={(event) => search(event.target.value)} />
          </label>
        </header>

        <div className="content">
          <section className="file-pane" aria-label="Contenuto cartella">
            {editor ?? <div className="actions" aria-label="Azioni sui file">
              <button className="action primary" disabled><Upload aria-hidden="true" />Importa</button>
              <button className="action" disabled><FolderPlus aria-hidden="true" />Nuova cartella</button>
              <button className="action" disabled><Share2 aria-hidden="true" />Esporta</button>
            </div>}
            <div className="table-frame" aria-busy={loading || undefined}>
              <table>
                <thead><tr>
                  <th scope="col" aria-sort={ascending ? 'ascending' : 'descending'}>{sort ? <button className="sort" onClick={sort}>Nome <SortIcon aria-hidden="true" /></button> : <span className="sort">Nome <SortIcon aria-hidden="true" /></span>}</th>
                  <th scope="col">Dimensione</th>{!live && <th scope="col">Modificato</th>}<th scope="col">{live ? 'Disponibilità' : 'Stato'}</th>
                </tr></thead>
                <tbody>
                  {shown.map((entry) => <tr key={entry.id} data-selected={picked(entry)}>
                    <td><button className="entry-name" aria-pressed={picked(entry)}
                      title={trashView ? undefined : entry.kind === 'folder' ? 'Doppio click o Invio per aprire' : activate ? 'Doppio click o Invio per aprire' : undefined}
                      onClick={() => select(entry.id)} onDoubleClick={() => open(entry)}
                      onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); open(entry); } }}
                      draggable={!!moveTo} onDragStart={(event) => { event.dataTransfer.setData(NODE, entry.id); event.dataTransfer.effectAllowed = 'move'; }}
                      {...(entry.kind === 'folder' ? dropOn(entry.id, moveTo) : {})}>
                      <EntryIcon entry={entry} /><span>{entry.name}</span>
                    </button></td>
                    <td>{entry.kind === 'file' ? size(entry.bytes) : '—'}</td>
                    {!live && <td>{entry.modified ? date.format(new Date(entry.modified)).replace(', ', ' ') : '—'}</td>}
                    <td>{entry.kind === 'file' ? <FileStatus status={entry.status} /> : '—'}</td>
                  </tr>)}
                </tbody>
              </table>
              {loading ? <p className="table-empty" role="status">Lettura del catalogo…</p> : error ? <div className="table-empty"><p role="alert">{error}</p><button className="action" onClick={reload}>Ricarica</button></div> : shown.length === 0 && <div className="table-empty"><FolderOpen aria-hidden="true" /><p>{query.trim() ? 'Nessun risultato' : 'Questa cartella è vuota'}</p></div>}
            </div>
          </section>
          <Details file={selected} clear={() => select(null)} locate={live && query.trim() && selected ? () => navigate(selected.parentId) : undefined} />
        </div>
        <footer className="statusbar">
          <span aria-live="polite">{!loading && !error && <>{shown.length} {shown.length === 1 ? 'elemento' : 'elementi'}{shown.some(picked) && ' · 1 selezionato'}</>}</span>
          {first && <button onClick={first}>Prima pagina</button>}
          {next && <button onClick={next}>Pagina successiva <ChevronRight aria-hidden="true" /></button>}
        </footer>
      </main>
    </div>
  );
}
