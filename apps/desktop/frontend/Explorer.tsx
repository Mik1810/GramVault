import {
  ArrowDown, ArrowLeft, ArrowRight, ArrowUp, ArrowUpDown, CheckCircle2, ChevronDown, ChevronRight, Clock3, Download,
  File, FolderOpen, FolderPlus, History, Home, Loader2, PanelRight, Play, RotateCw,
  Search, Settings, Trash2, Upload, VideoOff, X,
} from 'lucide-react';
import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent as ReactKeyboardEvent, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent, type ReactNode } from 'react';
import type { Entry, FileEntry, Folder } from './demo';
import { fileIcon } from './fileIcons';
import type { FolderSize } from './folderSizes';
import { decoderMissing, decoderText, mediaKind, type Package } from './media';
import { isWindows, packagedAs } from './platform';
import { Player } from './Player';
import { Commands, More, Tooltips, useOverflow } from './Overflow';
import { dateFormat, language, numberFormat, t } from './i18n';
import type { ReadFolderPage } from './sidebarPages';
import { useSidebarBranch } from './useSidebarBranch';
import { listDensity } from './listDensity';
import { DETAILS, SIDEBAR, draggedWidth, keyedWidth, saveWidth, storedWidth, type Pane } from './paneWidth';
import { highlightParts } from './searchGroups';
import { fileLayout, roomUnderBar, type FileLayout } from './fileLayout';
import { GRID_EDGE, gridCells, saveFileView, storedFileView, type FileView } from './fileView';
import { pictureKind, type Picture } from './previews';
import { pictured, usePictures } from './usePictures';
import { ViewMenu } from './ViewMenu';
import { FolderIcon } from './FolderIcon';
import { isOwnFolder } from './savedFiles';
import { isUploading } from './uploadRows';
import { ContextMenu } from './ContextMenu';
import { selectionForMenu, type MenuItem, type MenuKind } from './listMenu';
import { BAND_START, bandSelection, edgeScroll } from './rubberBand';

const date = dateFormat({ dateStyle: 'short', timeStyle: 'short', timeZone: 'UTC' });
const quantity = numberFormat({ maximumFractionDigits: 1 });

export function size(bytes: FileEntry['bytes']): string {
  if (bytes === null) return '—';
  const count = BigInt(bytes);
  for (const [unit, divisor] of [['EB', 10n ** 18n], ['PB', 10n ** 15n], ['TB', 10n ** 12n], ['GB', 10n ** 9n], ['MB', 10n ** 6n], ['KB', 10n ** 3n]] as const) {
    if (count >= divisor) return `${quantity.format(Number((count * 10n + divisor / 2n) / divisor) / 10)} ${unit}`;
  }
  return `${quantity.format(count)} B`;
}

/** The top of the archive, where the folder of the Saved Messages is. */
const TopFolder = createContext<string | undefined>(undefined);

/** Folders keep the Windows-style folder; files show the icon of their extension. */
function EntryIcon({ entry }: { entry: Entry }) {
  const top = useContext(TopFolder);
  if (entry.kind === 'folder') return <FolderIcon className="entry-icon" saved={isOwnFolder(entry, top)} empty={entry.empty} />;
  return <img className="entry-icon file-type-icon" src={fileIcon(entry.name)} alt="" aria-hidden="true" draggable={false} />;
}

/**
 * What stands for an entry in the grid: its picture (#121), blurred until the
 * real one arrives, or its icon. A film has a play mark on it.
 */
function GridArt({ entry, picture }: { entry: Entry; picture?: Picture }) {
  const film = pictureKind(entry.name) === 'film';
  const [tall, setTall] = useState(false);
  const [broken, setBroken] = useState<string>();
  const src = picture && !picture.none ? picture.src ?? picture.small : undefined;
  const shown = src && src !== broken ? src : undefined;
  return <span className="grid-art" data-picture={shown ? '' : undefined}>
    {shown ? <img className="entry-icon picture" src={shown} alt="" aria-hidden="true" draggable={false} data-tall={tall || undefined} data-film={film || undefined}
      onLoad={({ currentTarget: { naturalWidth, naturalHeight } }) => setTall(naturalHeight > naturalWidth)} onError={() => setBroken(shown)} />
      : <EntryIcon entry={entry} />}
    {shown && film && <span className="play-mark" aria-hidden="true"><Play /></span>}
    {entry.kind === 'file' && <StateBadge status={entry.status} />}
  </span>;
}

const day = dateFormat({ day: '2-digit', month: '2-digit', year: '2-digit', hour: '2-digit', minute: '2-digit' });

/** Upload time of a file's current version, in local time. */
function uploaded(entry: Entry): string {
  if (entry.kind !== 'file' || !('uploadedAt' in entry) || !entry.uploadedAt) return '';
  return day.format(new Date(entry.uploadedAt)).replace(',', '');
}

/** A folder's name; the root has none and is shown as the archive. */
export function folderName(folder: Folder): string {
  return folder.name || t('explorer.root');
}

type Column = 'name' | 'type' | 'size' | 'uploaded';

/** A column header that orders the list; the arrow shows the direction. */
function SortHeader({ label, column, current, descending, sortBy }: { label: string; column: Column; current?: Column; descending: boolean; sortBy?: (key: Column) => void }) {
  const active = current === column;
  const Arrow = descending ? ArrowDown : ArrowUp;
  return <th scope="col" className="sortable" aria-sort={active ? (descending ? 'descending' : 'ascending') : undefined}>
    {sortBy ? <button className="sort" data-active={active} onClick={() => sortBy(column)}
      title={t('explorer.sortBy', { column: label.toLowerCase() })}>{label}{active && <Arrow aria-hidden="true" />}</button>
      : <span className="sort">{label}</span>}
  </th>;
}

function kindLabel(entry: Entry) {
  if (entry.kind === 'folder') return t('explorer.folderType');
  const ext = entry.name.includes('.') ? entry.name.split('.').at(-1)!.toUpperCase() : '';
  return ext ? t('explorer.fileType', { ext }) : t('explorer.file');
}

/**
 * Hover text of an entry, as File Explorer's: full name, type, size and date.
 * In the grid it tells the state too, which the list has in a column.
 */
function infoTip(entry: Entry, state = false): string {
  const lines = [entry.name, t('explorer.tipType', { type: kindLabel(entry) })];
  if (entry.kind === 'file') {
    lines.push(t('explorer.tipSize', { size: size(entry.bytes) }));
    const when = uploaded(entry);
    if (when) lines.push(t('explorer.tipUploaded', { date: when }));
    if (state) lines.push(t('explorer.tipCopy', { status: statusLabel(entry.status) }));
  }
  return lines.join('\n');
}

const statuses: FileEntry['status'][] = ['verified', 'pending', 'available', 'unknown', 'inaccessible', 'missing', 'uploading'];
const statusLabel = (status: FileEntry['status']) => t(`explorer.status.${status}`);

function FileStatus({ status }: { status: FileEntry['status'] }) {
  const positive = status === 'verified' || status === 'available';
  if (status === 'uploading') return <span className="state pending"><Loader2 className="spinning" aria-hidden="true" />{statusLabel(status)}</span>;
  const Icon = positive ? CheckCircle2 : Clock3;
  return <span className={`state ${positive ? 'verified' : 'pending'}`}><Icon aria-hidden="true" />{statusLabel(status)}</span>;
}

/** The state on a grid icon, only when the file is not simply on the channel. */
function StateBadge({ status }: { status: FileEntry['status'] }) {
  if (status === 'verified' || status === 'available') return null;
  const uploading = status === 'uploading';
  const Icon = uploading ? Loader2 : Clock3;
  return <span className="state-badge" data-uploading={uploading || undefined} role="img" aria-label={statusLabel(status)}>
    <Icon className={uploading ? 'spinning' : undefined} aria-hidden="true" /></span>;
}

/**
 * The narrowest width of each column after Nome that fits its longest
 * possible value and its header with the sort arrow, measured in the
 * window's font: nothing wraps or is cut, and Nome gets the rest.
 * Returned as CSS variables for the table, cached per language and text size.
 */
let measuredColumns: { language: string; textSize: number; live: CSSProperties; demo: CSSProperties } | null = null;
function columnWidths(live: boolean, textSize: number): CSSProperties {
  if (measuredColumns?.language !== language() || measuredColumns.textSize !== textSize) {
    const context = document.createElement('canvas').getContext('2d');
    if (!context) return {};
    context.font = `${textSize}px ${getComputedStyle(document.documentElement).fontFamily}`;
    const text = (...values: string[]) => Math.max(...values.map((value) => context.measureText(value).width));
    // EDGE absorbs the sub-pixel differences between the canvas measure and
    // each row's text at display scales above 100% (seen at 125%).
    const PAD = 20, ARROW = 21, ICON = 14 + 5, EDGE = 6;
    const fit = (header: string, sortable: boolean, ...values: string[]) =>
      Math.ceil(Math.max(text(header) + (sortable ? ARROW : 0), text(...values)) + PAD + EDGE);
    const column = (key: 'type' | 'size' | 'uploaded' | 'copy' | 'modified') => t(`explorer.columns.${key}`);
    const big = quantity.format(999.9);
    const type = (header: boolean) => fit(column('type'), header, t('explorer.folderType'), t('explorer.fileType', { ext: 'SQLITE' }));
    const bytes = (header: boolean) => fit(column('size'), header, `${big} MB`, `${big} GB`, `${big} KB`);
    // The widest date this locale writes: two-digit fields and an AM/PM mark if it uses one.
    const date = fit(column('uploaded'), true, day.format(new Date(2028, 11, 28, 23, 58)).replace(',', ''), day.format(new Date(2028, 11, 28, 11, 58)).replace(',', ''));
    const copy = Math.ceil(Math.max(text(column('copy')), ICON + text(...statuses.map(statusLabel))) + PAD + EDGE);
    const vars = (widths: number[]) => Object.fromEntries([
      ...widths.map((width, index) => [`--column-${index + 2}`, `${width}px`]),
      ['--table-min', `${widths.reduce((sum, width) => sum + width, 0) + 160}px`],
    ]) as CSSProperties;
    measuredColumns = {
      language: language(),
      textSize,
      live: vars([type(true), bytes(true), date, copy]),
      demo: vars([fit(column('modified'), false, '28/12/28 23:58 PM'), type(false), bytes(false), copy]),
    };
  }
  return live ? measuredColumns.live : measuredColumns.demo;
}

type Move = (nodes: string[], parent: string) => void;

/** The folder (by `data-folder-id`) under a point in CSS pixels, if any. */
export function folderAt(x: number, y: number): string | null {
  const element = document.elementFromPoint(x, y);
  return element instanceof Element ? element.closest<HTMLElement>('[data-folder-id]')?.dataset.folderId ?? null : null;
}

type Drag = { ids: string[]; name: string; x: number; y: number; moving: boolean; over: string | null };

/**
 * Moving entries with the mouse. HTML5 drag-and-drop is unavailable while the
 * window accepts files from the system shell, so pointer events are used:
 * press on a row, move a few pixels, release over a folder. Dragging a
 * selected row moves the whole selection.
 */
function usePointerDrag(moveTo: Move | undefined, chosen: (entry: Entry) => string[]) {
  const [drag, setDrag] = useState<Drag | null>(null);
  const dragged = useRef(false);

  useEffect(() => {
    if (!drag) return;
    function move(event: PointerEvent) {
      setDrag((current) => {
        if (!current) return current;
        const moving = current.moving || Math.hypot(event.clientX - current.x, event.clientY - current.y) > 6;
        return { ...current, moving, x: moving ? event.clientX : current.x, y: moving ? event.clientY : current.y, over: moving ? folderAt(event.clientX, event.clientY) : null };
      });
    }
    function up(event: PointerEvent) {
      setDrag((current) => {
        if (current?.moving && moveTo) {
          dragged.current = true;
          const target = folderAt(event.clientX, event.clientY);
          if (target && !current.ids.includes(target)) moveTo(current.ids, target);
        }
        return null;
      });
    }
    function cancel(event: KeyboardEvent) { if (event.key === 'Escape') setDrag(null); }
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('keydown', cancel);
    return () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('keydown', cancel);
    };
  }, [drag, moveTo]);

  function start(event: ReactPointerEvent, entry: Entry) {
    if (!moveTo || event.button !== 0 || event.ctrlKey || event.shiftKey || event.metaKey) return;
    dragged.current = false;
    const ids = chosen(entry);
    setDrag({ ids, name: ids.length > 1 ? t('explorer.dragItems', { count: ids.length }) : entry.name, x: event.clientX, y: event.clientY, moving: false, over: null });
  }

  /** True once after a drag ended, so the trailing click does not select. */
  function consumeClick() {
    const was = dragged.current;
    dragged.current = false;
    return was;
  }

  return { drag: drag?.moving ? drag : null, start, consumeClick };
}

type TreeProps = {
  folder: Folder;
  active: string;
  highlight: string | null;
  expanded: ReadonlySet<string>;
  navigate: (id: string) => void;
  toggle: (id: string) => void;
  folders?: (id: string) => readonly Folder[];
  readFolders?: ReadFolderPage;
  folderGeneration?: number;
  /** Keep the active breadcrumb visible even when its sibling page is still unloaded. */
  pathChildren?: ReadonlyMap<string, Folder>;
};

function FolderBranch({ folder, ...tree }: TreeProps) {
  const isOpen = tree.expanded.has(folder.id);
  const { page, loading, failed, more, retry } = useSidebarBranch(folder.id, isOpen, tree.readFolders, tree.folderGeneration ?? 0);
  const children = tree.readFolders ? page?.entries ?? [] : tree.folders?.(folder.id) ?? [];
  const onPath = tree.pathChildren?.get(folder.id);
  const branches = onPath && !children.some((child) => child.id === onPath.id) ? [...children, onPath] : children;
  const expandable = branches.length > 0 || (!!tree.readFolders && (!page || !!page.next || loading || failed));
  const ExpandIcon = isOpen ? ChevronDown : ChevronRight;
  return (
    <li>
      <div className="tree-row" data-active={tree.active === folder.id} data-drop={tree.highlight === folder.id}>
        <button className="tree-location" data-folder-id={folder.id} title={folderName(folder)} aria-current={tree.active === folder.id ? 'location' : undefined} onClick={() => tree.navigate(folder.id)}>
          {folder.parentId === null ? <Home className="entry-icon" aria-hidden="true" /> : <EntryIcon entry={folder} />}<span>{folderName(folder)}</span>
        </button>
        {/* Aligned with Cestino; the expand arrow sits on the right, like the archive menu's. */}
        {expandable && <button className="tree-toggle" aria-label={t(isOpen ? 'explorer.collapse' : 'explorer.expand', { name: folderName(folder) })} aria-expanded={isOpen} onClick={() => tree.toggle(folder.id)}>
          <ExpandIcon aria-hidden="true" />
        </button>}
      </div>
      {isOpen && expandable && <ul aria-busy={loading}>
        {branches.map((branch) => <FolderBranch key={branch.id} folder={branch} {...tree} />)}
        {loading && <li className="tree-status" role="status">{t('explorer.readingFolders')}</li>}
        {!loading && failed && <li className="tree-status">
          <button className="tree-page-action" onClick={retry}>{t('explorer.retryFolders')}</button>
        </li>}
        {!loading && !failed && page?.next && <li className="tree-status">
          <button className="tree-page-action" aria-label={t('explorer.moreFoldersIn', { name: folderName(folder) })} onClick={more}>{t('explorer.moreFolders')}</button>
        </li>}
      </ul>}
    </li>
  );
}

/** The narrowest the file list gets when the Details pane widens (#102); matches styles.css. */
const LIST_MIN_WIDTH = 240;

/** The picture of the entry in the Details pane, whole. A film is there as if paused: nothing is read of it until it is started. */
function DetailArt({ entry, src, broken, play }: { entry: Entry; src: string | undefined; broken: () => void; play?: () => void }) {
  const art = src ? <img src={src} alt="" draggable={false} onError={broken} /> : play ? null : <EntryIcon entry={entry} />;
  return play ? <button type="button" className="detail-art" aria-label={t('player.watch')} title={t('player.watch')} onClick={play}>{art}<span className="play-mark" aria-hidden="true"><Play /></span></button>
    : <div className="detail-art" aria-hidden="true">{art}</div>;
}

type DetailsProps = {
  entry: Entry | undefined; folderSize?: FolderSize; many?: number; clear: () => void; locate?: () => void; download?: (id: string) => void;
  /** Opens the versions of a file (#115). */
  versions?: (id: string) => void;
  /** The archive whose files can be played now (#117). */
  playFrom?: string;
  /** Whether something is playing in the pane. */
  onPlaying: (playing: boolean) => void;
};

function Details({ entry, folderSize, many = 0, clear, locate, download, versions, playFrom, onPlaying }: DetailsProps) {
  const [playing, setPlaying] = useState<string | null>(null);
  /** Counts the players that gave up: the next one is new. */
  const [closed, setClosed] = useState(0);
  const kind = entry?.kind === 'file' && playFrom && many <= 1 ? mediaKind(entry.name) : null;
  const media = kind === 'video' || kind === 'audio' ? entry?.name : undefined;
  const missing = useMemo(() => {
    if (isWindows || !media) return false;
    const element = document.createElement('video');
    return decoderMissing(media, (type) => element.canPlayType(type));
  }, [media]);
  const [from, setFrom] = useState<Package | null>(null);
  useEffect(() => {
    if (!missing) return;
    let alive = true;
    void packagedAs().then((found) => { if (alive) setFrom(found); });
    return () => { alive = false; };
  }, [missing]);
  const playable = (kind === 'video' || kind === 'audio') && !missing;
  const started = playable && playing === entry?.id;
  // A film waits behind its picture, music in its player.
  const player = playable && (started || kind === 'audio') ? kind : null;
  // While it is on its way its room is kept; without one there is the icon.
  const { setting, pictureOf } = usePictures(entry && many <= 1 ? [entry] : NOTHING, playFrom);
  const picture = entry && pictureOf(entry);
  const [broken, setBroken] = useState<string>();
  const src = picture && !picture.none ? picture.src ?? picture.small : undefined;
  const coming = !!playFrom && setting.on && !!entry && !!pictured(entry) && !picture?.none;
  const film = playable && kind === 'video';
  const shown = src === broken ? undefined : src;
  const art = !player && (film || !!shown || (!src && coming));
  // Another file, or none: what was playing is not taken up again later.
  useEffect(() => { if (playing && playing !== entry?.id) setPlaying(null); }, [entry?.id, playing]);
  useEffect(() => { onPlaying(started); return () => onPlaying(false); }, [started, onPlaying]);
  return (
    <aside className={`details${player ? ' with-player' : art ? ' with-art' : ''}`} aria-label={t('explorer.details')}>
      {many > 1 ? <div className="detail-empty"><File aria-hidden="true" /><p>{t('explorer.selected', { count: many })}</p>
        <button className="action" onClick={clear}>{t('explorer.deselect')}</button></div> : entry ? <>
        <div className="detail-top">
          <EntryIcon entry={entry} />
          <button className="icon-button" aria-label={t('explorer.deselect')} onClick={clear}><X aria-hidden="true" /></button>
        </div>
        {art && <DetailArt entry={entry} src={shown} broken={() => setBroken(src)} play={film ? () => setPlaying(entry.id) : undefined} />}
        {player && <Player key={`${entry.id} ${closed}`} vault={playFrom!} node={entry.id} name={entry.name} kind={player} poster={shown} begin={started ? undefined : () => setPlaying(entry.id)}
          download={download ? () => download(entry.id) : undefined} close={() => { setPlaying(null); setClosed((count) => count + 1); }} />}
        <h2 title={entry.name}>{entry.name}</h2>
        <dl>
          <div><dt>{t('explorer.columns.type')}</dt><dd>{kindLabel(entry)}</dd></div>
          {entry.kind === 'folder' && folderSize && <>
            <div><dt>{t('explorer.columns.size')}</dt><dd>{size(folderSize.bytes)}</dd></div>
            <div><dt>{t('explorer.contains')}</dt><dd>{t('explorer.containsFiles', { count: folderSize.files })}</dd></div>
          </>}
          {entry.kind === 'file' && <>
            <div><dt>{t('explorer.columns.size')}</dt><dd>{size(entry.bytes)}</dd></div>
            {'version' in entry ? <div><dt>{t('explorer.version')}</dt><dd>{entry.version}</dd></div> : <div><dt>{t('explorer.revision')}</dt><dd>{entry.revision}</dd></div>}
            <div><dt>{'version' in entry ? t('explorer.integrity') : t('explorer.copy')}</dt><dd><FileStatus status={entry.status} /></dd></div>
          </>}
        </dl>
        {locate && <button className="action wide" onClick={locate}><FolderOpen aria-hidden="true" />{t('explorer.goToFolder')}</button>}
        {kind === 'unsupported' && <p className="player-note"><VideoOff aria-hidden="true" />{t('player.format')}</p>}
        {missing && from && <p className="player-note"><VideoOff aria-hidden="true" />{t(decoderText(from))}</p>}
        {entry.kind === 'file' && <div className="detail-actions">
          <button className={started ? 'action' : 'action primary'} disabled={!download} onClick={() => download?.(entry.id)}><Download aria-hidden="true" />{t('explorer.download')}</button>
          {versions && !isUploading(entry) && <button className="action icon" aria-label={t('versions.title')} data-tip={t('versions.title')} onClick={() => versions(entry.id)}><History aria-hidden="true" /></button>}
        </div>}
      </> : <div className="detail-empty"><File aria-hidden="true" /><p>{t('explorer.selectHint')}</p></div>}
    </aside>
  );
}

type ExplorerProps = Omit<TreeProps, 'active' | 'folder' | 'highlight'> & {
  /** A card above the file list about the whole archive (a fork to realign). */
  notice?: ReactNode;
  path: readonly Folder[];
  shown: readonly Entry[];
  /** The focused entry: the one clicked last. */
  selectedId: string | null;
  select: (id: string | null) => void;
  /**
   * All selected entries, when the view supports selecting several (Ctrl,
   * Shift, Ctrl+A); `selectMany` replaces the selection and its focus.
   */
  selectedIds?: ReadonlySet<string>;
  selectMany?: (ids: string[], focus: string | null) => void;
  query: string;
  search: (query: string) => void;
  /** Search results: the entry where the names that contain the text further on begin, after a divider row. */
  insideAt?: number | null;
  /** The folders of the list whose size is known. */
  folderSizes?: ReadonlyMap<string, FolderSize>;
  /** Search results: the part of each name that matches, as UTF-16 offsets. */
  matches?: ReadonlyMap<string, readonly [number, number]>;
  ascending?: boolean;
  sort?: () => void;
  /** Order of the live list by column; clicking a header calls `sortBy`. */
  sortKey?: 'name' | 'type' | 'size' | 'uploaded';
  descending?: boolean;
  sortBy?: (key: 'name' | 'type' | 'size' | 'uploaded') => void;
  live?: boolean;
  switchArchive?: () => void;
  /** Reads the next page of the folder; called when the list nears its end. */
  more?: () => void;
  loadingMore?: boolean;
  /** Entries in the folder when the list is paged; otherwise `shown` counts. */
  total?: number | null;
  reload?: () => void;
  loading?: boolean;
  error?: string | null;
  /** Command bar when the vault can be edited; otherwise disabled demo commands. */
  editor?: ReactNode;
  /** Status line shown at the bottom of the navigation pane. */
  mode?: string;
  /** The Transfers page: its sidebar entry and the view shown instead of the files. */
  transfers?: { open: () => void; active: boolean; count: number; view: ReactNode };
  /** Archive switcher shown at the top of the navigation pane. */
  archives?: ReactNode;
  /** TDLib connection state, which colours the status dot. */
  connection?: string;
  openTrash?: () => void;
  /** In the trash, rows (folders too) are selected instead of opened. */
  trashView?: boolean;
  /** Double click or Enter on a file. */
  activate?: (id: string) => void;
  /** Saves a verified copy of a file. */
  download?: (id: string) => void;
  /** Opens the versions of a file (#115). */
  versions?: (id: string) => void;
  /** The archive whose files the Details pane can play now (#117). */
  playFrom?: string;
  /** Moves an entry into a folder (by dragging). */
  moveTo?: Move;
  /** Files from the system are being dragged over this folder. */
  dropTarget?: string | null;
  settings?: () => void;
  /** The automatic sync, shown on the Settings button. */
  syncMark?: 'running' | 'paused' | null;
  /** Entry whose name is being edited in its row. */
  renaming?: string | null;
  /** Ends the edit: the new name, or null when cancelled or unchanged. */
  rename?: (id: string, name: string | null) => void;
  /** The open archive's name, for its top folder in messages. */
  archiveName?: string | null;
  /** The right-click menu's items, for the selection or the empty list. */
  contextMenu?: (kind: MenuKind) => MenuItem[];
};

/**
 * In-place rename as in Windows Explorer: the name is selected without its
 * extension; Enter or leaving the field confirms, Esc cancels.
 */
function RenameField({ name, folder, done }: { name: string; folder: boolean; done: (name: string | null, restoreFocus: boolean) => void }) {
  const [value, setValue] = useState(name);
  const field = useRef<HTMLInputElement>(null);
  const ended = useRef(false);
  useEffect(() => {
    const input = field.current;
    if (!input) return;
    input.focus();
    const dot = name.lastIndexOf('.');
    input.setSelectionRange(0, !folder && dot > 0 ? dot : name.length);
  }, [name, folder]);
  function finish(next: string | null, restoreFocus: boolean) {
    if (ended.current) return;
    ended.current = true;
    const text = next?.trim() ?? '';
    done(text && text !== name ? text : null, restoreFocus);
  }
  return <input ref={field} className="rename-field" aria-label={t('explorer.newName')} value={value} maxLength={1024} spellCheck={false}
    onChange={(event) => setValue(event.target.value)}
    onKeyDown={(event) => {
      event.stopPropagation();
      if (event.key === 'Enter') { event.preventDefault(); finish(value, true); }
      else if (event.key === 'Escape') { event.preventDefault(); finish(null, true); }
    }}
    onBlur={() => finish(value, false)} />;
}

/** Lines drawn above and below the visible ones, for smooth scrolling. */
const OVERSCAN = { list: 12, grid: 2 };

/**
 * Only the entries in view (plus a margin) are drawn: a folder with many
 * thousands of them scrolls without creating an element for each. Near the
 * end of the loaded entries the next page is requested. `layoutFor` places
 * the entries in a pane of a given width and text size.
 */
function useWindow(layoutFor: (width: number, textSize: number) => FileLayout, shape: FileView, more: (() => void) | undefined, active: boolean) {
  const frame = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: 800, width: 0, textSize: 13 });
  const margin = shape === 'list' ? OVERSCAN.list : OVERSCAN.grid;
  const layout = layoutFor(view.width, view.textSize);
  const latest = useRef(layoutFor);
  latest.current = layoutFor;
  // Before the paint: the grid needs the width for its columns.
  useLayoutEffect(() => {
    if (!active) return;
    const element = frame.current;
    if (!element) return;
    let textSize = parseFloat(getComputedStyle(document.documentElement).fontSize);
    const update = () => {
      const room = roomUnderBar(element);
      element.style.paddingBottom = room > 0 ? `${room}px` : '';
      const { scrollTop: top, clientHeight: height, clientWidth: width } = element;
      const active = document.activeElement;
      // Move focus to the list before a scroll unmounts its focused row.
      if (active instanceof HTMLElement && element.contains(active) && active.dataset.rowIndex !== undefined) {
        const index = Number(active.dataset.rowIndex);
        const [first, last] = latest.current(width, textSize).drawn(top, height, margin);
        if (index < first || index >= last) element.focus({ preventScroll: true });
      }
      setView((previous) => previous.top === top && previous.height === height && previous.width === width && previous.textSize === textSize
        ? previous : { top, height, width, textSize });
    };
    update();
    element.addEventListener('scroll', update, { passive: true });
    const resize = new ResizeObserver(() => {
      textSize = parseFloat(getComputedStyle(document.documentElement).fontSize);
      update();
    });
    resize.observe(element);
    // It follows the text size: the column header, or the grid's own probe.
    const text = element.querySelector('thead, .text-probe');
    if (text) resize.observe(text);
    return () => { element.removeEventListener('scroll', update); resize.disconnect(); };
  }, [active, shape, margin]);
  const [start, end] = layout.drawn(view.top, view.height, margin);
  const firstVisible = layout.firstAt(view.top);
  useEffect(() => {
    if (active && more && end >= layout.count - margin * layout.columns) more();
  }, [active, more, end, layout.count, layout.columns, margin]);
  // Another view, or other columns (the window or a pane resized): the same
  // entries stay in sight instead of the same distance from the top.
  const arrangement = `${shape}:${layout.columns}`;
  const kept = useRef({ arrangement, entry: 0 });
  useLayoutEffect(() => {
    const element = frame.current;
    if (kept.current.arrangement === arrangement) kept.current.entry = firstVisible;
    else {
      kept.current.arrangement = arrangement;
      if (element && element.scrollTop > 0) element.scrollTop = layout.scrollTopOf(kept.current.entry);
    }
  });
  return { frame, layout, start, end, firstVisible, textSize: view.textSize };
}

type PendingListFocus =
  | { kind: 'row'; key: string; id: string }
  | { kind: 'page'; key: string; from: number; index: number; extend: boolean; focusOnly: boolean }
  | { kind: 'folder'; key: string };

/**
 * The inner edge of a side pane, dragged to make it wider or narrower:
 * the right edge of the sidebar (UI-06), the left edge of Details (#102).
 * Arrows, Home and End when focused; a double click brings back the normal
 * width. The width is kept on this PC once changed. `room` gives, when the
 * drag starts, the pane's shown width and how much wider it can grow before
 * the file list gets too narrow.
 */
function PaneResize({ pane, width, resize, label, tip, className, room }: {
  pane: Pane; width: number; resize: (width: number, keep: boolean) => void; label: string; tip: string; className: string;
  room?: () => { shown: number; spare: number };
}) {
  const [dragging, setDragging] = useState(false);
  return <div className={className} role="separator" aria-orientation="vertical" tabIndex={0}
    aria-label={label} title={tip}
    aria-valuemin={pane.min} aria-valuemax={pane.max} aria-valuenow={width}
    data-dragging={dragging ? '' : undefined}
    onDoubleClick={() => resize(pane.normal, true)}
    onKeyDown={(event) => {
      const next = keyedWidth(pane, width, event.key);
      if (next === null) return;
      event.preventDefault();
      resize(next, true);
    }}
    onPointerDown={(event) => {
      if (event.button !== 0) return;
      event.preventDefault();
      const handle = event.currentTarget;
      handle.setPointerCapture(event.pointerId);
      setDragging(true);
      const start = event.clientX;
      // A pane shown narrower than its saved width (a narrow window) starts
      // the drag from what is on screen, and grows only into the spare room.
      const space = room?.();
      const from = space ? Math.min(width, space.shown) : width;
      const limit = space ? space.shown + space.spare : Infinity;
      let last = from;
      const move = (next: PointerEvent) => { last = Math.min(draggedWidth(pane, from, next.clientX - start), Math.max(from, limit)); resize(last, false); };
      const up = () => {
        setDragging(false);
        handle.removeEventListener('pointermove', move);
        handle.removeEventListener('pointerup', up);
        handle.removeEventListener('pointercancel', up);
        resize(last, true);
      };
      handle.addEventListener('pointermove', move);
      handle.addEventListener('pointerup', up);
      handle.addEventListener('pointercancel', up);
    }} />;
}

/** A name with the part that matches the search marked. */
function MarkedName({ name, range }: { name: string; range?: readonly [number, number] }) {
  const parts = highlightParts(name, range);
  return parts ? <>{parts[0]}<mark>{parts[1]}</mark>{parts[2]}</> : <>{name}</>;
}

const NOTHING: readonly Entry[] = [];

export function Explorer({ notice, path, shown, selectedId, select, selectedIds, selectMany, query, search, insideAt, matches, folderSizes, ascending = true, sort, sortKey, descending = false, sortBy, live, switchArchive, more, loadingMore, total, reload, loading, error, editor, mode, openTrash, trashView, activate, download, versions, moveTo, playFrom, dropTarget, settings, syncMark, renaming, rename, connection, archives, transfers, contextMenu, archiveName, ...tree }: ExplorerProps) {
  const [fileView, setFileView] = useState(storedFileView);
  const grid = fileView !== 'list';
  const [sideWidth, setSideWidth] = useState(() => storedWidth(SIDEBAR));
  const resizeSidebar = (width: number, keep: boolean) => {
    setSideWidth(width);
    if (keep) saveWidth(SIDEBAR, width);
  };
  const [detailsWidth, setDetailsWidth] = useState(() => storedWidth(DETAILS));
  const resizeDetails = (width: number, keep: boolean) => {
    setDetailsWidth(width);
    if (keep) saveWidth(DETAILS, width);
  };
  const [playing, setPlaying] = useState(false);
  // In search results a divider separates the two groups; selection and keys
  // only see entries.
  const rows = useWindow((width, textSize) => {
    if (fileView === 'list') return fileLayout({ count: shown.length, at: insideAt, lineHeight: Math.max(listDensity().height, Math.ceil(textSize * 1.4)) });
    const { columns, columnWidth, lineHeight } = gridCells(fileView, width, textSize);
    return fileLayout({ count: shown.length, at: insideAt, columns, columnWidth, lineHeight, dividerHeight: Math.ceil(textSize * 2.6) });
  }, fileView, more, !transfers?.active);
  const { layout, start: entryStart, end: entryEnd } = rows;
  const { setting: previewSetting, pictureOf } = usePictures(grid && !transfers?.active ? shown.slice(entryStart, entryEnd) : NOTHING, playFrom);
  const rowHeight = layout.lineHeight;
  const dividerShown = layout.divider !== null && entryStart <= layout.divider && layout.divider < entryEnd;
  // The room of the entries not drawn, above and below.
  const roomAbove = entryStart >= entryEnd ? 0 : layout.divider === entryStart ? layout.dividerTop : layout.topOf(entryStart);
  const roomBelow = entryStart >= entryEnd ? 0 : layout.height - layout.topOf(entryEnd - 1) - rowHeight;
  /** What is above the first entry in the scrolled content. */
  const headOf = (frame: HTMLElement) => (grid ? GRID_EDGE.y : frame.querySelector('thead')?.offsetHeight ?? 0);
  const divider = <tr key="search-divider" className="search-divider"><td colSpan={5}>{t('explorer.containing', { text: query.trim() })}</td></tr>;
  // A different list starts from its top.
  // A new order starts from the top too, as in File Explorer: staying at the
  // bottom would load page after page of the new order.
  const listKey = `${path.at(-1)!.id}:${trashView ? 'trash' : ''}:${query}:${sortKey ?? ''}:${descending}`;
  const [roving, setRoving] = useState<{ key: string; id: string }>();
  const pendingFocus = useRef<PendingListFocus | null>(null);
  const rangeStart = useRef<{ key: string; id: string } | null>(null);
  const activeIndex = roving?.key === listKey ? shown.findIndex(({ id }) => id === roving.id) : -1;
  const focusable = activeIndex >= entryStart && activeIndex < entryEnd
    ? activeIndex : Math.max(entryStart, Math.min(rows.firstVisible, entryEnd - 1));
  useEffect(() => { if (rows.frame.current) rows.frame.current.scrollTop = 0; }, [listKey, rows.frame]);
  const current = path.at(-1)!;
  const root = path[0];
  const navigate = tree.navigate;
  const listed = shown.find((entry) => entry.id === selectedId);
  // The list reloads from its first page at every change: a file further on
  // that is playing stays, as long as it is the one selected.
  const kept = useRef<Entry | undefined>(undefined);
  if (listed) kept.current = listed;
  const picked = listed ?? (playing && kept.current?.id === selectedId ? kept.current : undefined);
  const isSelected = (id: string) => (selectedIds ? selectedIds.has(id) : id === selectedId);
  const count = selectedIds ? shown.filter((entry) => selectedIds.has(entry.id)).length : picked ? 1 : 0;
  const [details, setDetails] = useState(false);
  const [menu, setMenu] = useState<{ x: number; y: number; kind: MenuKind } | null>(null);
  const menuItems = menu && contextMenu ? (menu.kind === 'entries'
    ? [...contextMenu('entries'), { label: t('explorer.details'), separator: true, run: () => setDetails(true) }]
    : contextMenu('empty')) : null;
  /** The Details pane on screen and the room the file list can still give it (#102). */
  const detailsRoom = () => {
    const shown = document.querySelector('.details')?.getBoundingClientRect().width ?? detailsWidth;
    const list = document.querySelector('.file-pane')?.getBoundingClientRect().width ?? 0;
    return { shown: Math.round(shown), spare: Math.max(0, Math.floor(list - LIST_MIN_WIDTH)) };
  };
  // The path drops its first folders into a "…" when it does not fit.
  const crumbBox = useRef<HTMLElement>(null);
  const crumbList = useRef<HTMLDivElement>(null);
  const crumbsHidden = useOverflow(crumbBox, crumbList, 'start', 34);
  const { drag, start, consumeClick } = usePointerDrag(trashView ? undefined : moveTo,
    (entry) => (isSelected(entry.id) && selectedIds && count > 1 ? shown.filter((item) => selectedIds.has(item.id)).map((item) => item.id) : [entry.id]));
  const highlight = drag?.over ?? dropTarget ?? null;

  /**
   * Click selects one entry; Ctrl+click adds or removes one; Shift+click
   * selects the range from the focused entry, as in Windows Explorer.
   */
  function choose(entry: Entry, event: { ctrlKey: boolean; shiftKey: boolean; metaKey: boolean }) {
    if (isUploading(entry)) return;
    rangeStart.current = null;
    if (!selectMany || !selectedIds) { select(entry.id); return; }
    if (event.shiftKey) {
      const ids = shown.map((item) => item.id);
      const from = selectedId ? ids.indexOf(selectedId) : -1;
      const to = ids.indexOf(entry.id);
      if (from < 0) { selectMany([entry.id], entry.id); return; }
      const range = ids.slice(Math.min(from, to), Math.max(from, to) + 1);
      // The focus (the anchor) stays where the range started.
      selectMany(event.ctrlKey ? [...new Set([...selectedIds, ...range])] : range, selectedId);
      return;
    }
    if (event.ctrlKey || event.metaKey) {
      const next = new Set(selectedIds);
      if (next.has(entry.id)) next.delete(entry.id);
      else next.add(entry.id);
      selectMany([...next], entry.id);
      return;
    }
    selectMany([entry.id], entry.id);
  }

  // Selection by dragging a rectangle from an empty spot or a cell other
  // than the name, as in File Explorer; dragging a name moves the entries.
  type Band = {
    startX: number; startY: number; pointerX: number; pointerY: number; moved: boolean;
    base: ReadonlySet<string> | null; entry: Entry | null;
    keys: { ctrlKey: boolean; shiftKey: boolean; metaKey: boolean }; timer: number | null;
    /** The last entry the band reached, focused when it ends. */
    last?: string | null;
  };
  const band = useRef<Band | null>(null);
  /** The row a band press started on, for a double click there. */
  const pressed = useRef<Entry | null>(null);
  /** The band already handled this click: the row's own click skips it. */
  const bandClick = useRef(false);
  const [bandBox, setBandBox] = useState<{ left: number; top: number; width: number; height: number } | null>(null);
  const contentPoint = (frame: HTMLElement, x: number, y: number) => {
    const box = frame.getBoundingClientRect();
    return { x: x - box.left + frame.scrollLeft, y: y - box.top + frame.scrollTop };
  };
  const drawBand = useRef<() => void>(() => undefined);
  drawBand.current = () => {
    const state = band.current;
    const frame = rows.frame.current;
    if (!state || !frame || !selectMany) return;
    const point = contentPoint(frame, state.pointerX, state.pointerY);
    setBandBox({
      left: Math.min(point.x, state.startX), top: Math.min(point.y, state.startY),
      width: Math.abs(point.x - state.startX), height: Math.abs(point.y - state.startY),
    });
    const head = headOf(frame);
    const ids = layout.touched({
      left: Math.min(point.x, state.startX) - GRID_EDGE.x, right: Math.max(point.x, state.startX) - GRID_EDGE.x,
      top: Math.min(point.y, state.startY) - head, bottom: Math.max(point.y, state.startY) - head,
    }).map((index) => shown[index]).filter((entry) => !isUploading(entry)).map(({ id }) => id);
    selectMany(bandSelection(ids, state.base), ids.at(-1) ?? (state.base ? selectedId ?? null : null));
    // The keys go on from the last entry the band reached.
    const last = ids.at(-1);
    if (last) setRoving({ key: listKey, id: last });
    state.last = last ?? null;
  };
  function endBand(frame: HTMLElement, pointer: number, click: boolean) {
    const state = band.current;
    band.current = null;
    if (!state) return;
    if (state.timer !== null) window.clearInterval(state.timer);
    if (frame.hasPointerCapture(pointer)) frame.releasePointerCapture(pointer);
    setBandBox(null);
    if (state.moved && state.last) {
      const index = shown.findIndex(({ id }) => id === state.last);
      frame.querySelector<HTMLElement>(`[data-row-index="${index}"]`)?.focus({ preventScroll: true });
    }
    if (!click || state.moved) return;
    rangeStart.current = null;
    bandClick.current = true;
    window.setTimeout(() => { bandClick.current = false; }, 0);
    if (state.entry) choose(state.entry, state.keys);
    else if (!state.keys.ctrlKey && !state.keys.metaKey) select(null);
  }
  useEffect(() => () => { if (band.current?.timer != null) window.clearInterval(band.current.timer); }, []);

  function focusRow(index: number) {
    const frame = rows.frame.current;
    const entry = shown[index];
    if (!frame || !entry) return;
    const button = frame.querySelector<HTMLButtonElement>(`[data-row-index="${index}"]`);
    if (button) {
      pendingFocus.current = null;
      button.focus({ preventScroll: true });
    } else {
      pendingFocus.current = { kind: 'row', key: listKey, id: entry.id };
      frame.focus({ preventScroll: true });
    }
    // The column header stays visible above the focused row.
    // The first line after the search divider keeps the divider in view.
    const minimum = layout.topOf(index) + rowHeight + headOf(frame) + roomUnderBar(frame) - frame.clientHeight;
    const maximum = layout.scrollTopOf(index);
    frame.scrollTop = Math.min(maximum, Math.max(minimum, frame.scrollTop));
  }

  function selectByKey(from: number, to: number, extend: boolean, focusOnly = false) {
    if (!extend) rangeStart.current = null;
    if (!focusOnly) {
      if (extend && selectMany) {
        const anchor = rangeStart.current;
        const prior = anchor?.key === listKey ? shown.findIndex(({ id }) => id === anchor.id) : -1;
        const first = prior < 0 ? from : prior;
        rangeStart.current = { key: listKey, id: shown[first].id };
        selectMany(shown.slice(Math.min(first, to), Math.max(first, to) + 1).map(({ id }) => id), shown[to].id);
      } else {
        select(shown[to].id);
      }
    }
    focusRow(to);
  }

  useLayoutEffect(() => {
    const request = pendingFocus.current;
    const frame = rows.frame.current;
    if (!request) return;
    if (!frame?.contains(document.activeElement) || error) {
      pendingFocus.current = null;
      return;
    }
    if (request.kind === 'folder') {
      if (loading || request.key === listKey) return;
      pendingFocus.current = null;
      focusRow(0);
    } else if (request.key !== listKey || loading) {
      pendingFocus.current = null;
    } else if (request.kind === 'row') {
      const index = shown.findIndex(({ id }) => id === request.id);
      if (index < 0) pendingFocus.current = null;
      else if (index >= entryStart && index < entryEnd && request.id !== renaming) focusRow(index);
    } else if (request.index < shown.length) {
      selectByKey(request.from, request.index, request.extend, request.focusOnly);
    } else if (!loadingMore && !more) {
      pendingFocus.current = null;
      // The last page ended before that column: its last entry, if below.
      const next = layout.vertical(request.from, 1);
      if (next !== request.from) selectByKey(request.from, next, request.extend, request.focusOnly);
    }
  });

  function listKeys(event: ReactKeyboardEvent<HTMLDivElement>) {
    const target = event.target;
    if (!(target instanceof HTMLElement) || event.altKey || event.nativeEvent.isComposing || !shown.length) return;
    const row = target.dataset.rowIndex;
    if (target !== event.currentTarget && row === undefined) return;
    const index = row === undefined ? focusable : Number(row);
    const entry = shown[index];
    if (!entry) return;
    const shortcut = event.ctrlKey || event.metaKey;
    // The menu key or Shift+F10 opens the menu at the focused entry.
    if (contextMenu && (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))) {
      event.preventDefault();
      if (!isSelected(entry.id)) select(entry.id);
      const box = (target.dataset.rowIndex === undefined ? null : target)?.getBoundingClientRect()
        ?? event.currentTarget.getBoundingClientRect();
      setMenu({ x: box.left + 24, y: box.bottom, kind: 'entries' });
      return;
    }
    if (shortcut && event.key.toLowerCase() === 'a' && selectMany) {
      event.preventDefault();
      pendingFocus.current = null;
      rangeStart.current = null;
      selectMany(shown.map(({ id }) => id), entry.id);
      return;
    }
    if (event.key === 'Enter') {
      event.preventDefault();
      if (entry.kind === 'folder' && !trashView) {
        pendingFocus.current = { kind: 'folder', key: listKey };
        event.currentTarget.focus({ preventScroll: true });
      }
      open(entry);
      return;
    }
    let next: number;
    switch (event.key) {
      case 'ArrowUp': next = layout.vertical(index, -1); break;
      // Below the last line loaded the next page may go on.
      case 'ArrowDown': next = index + layout.columns >= shown.length && (more || loadingMore) ? index + layout.columns : layout.vertical(index, 1); break;
      case 'ArrowLeft': if (!grid) return; next = index - 1; break;
      case 'ArrowRight': if (!grid) return; next = index + 1; break;
      case 'Home': next = 0; break;
      case 'End': next = shown.length - 1; break;
      default: return;
    }
    event.preventDefault();
    pendingFocus.current = null;
    if (next >= shown.length && (more || loadingMore)) {
      pendingFocus.current = { kind: 'page', key: listKey, from: index, index: next, extend: event.shiftKey, focusOnly: shortcut && !event.shiftKey };
      more?.();
    } else {
      selectByKey(index, Math.min(shown.length - 1, Math.max(0, next)), event.shiftKey, shortcut && !event.shiftKey);
    }
  }

  // Back and forward follow the folders visited in this window.
  const history = useRef<{ back: string[]; forward: string[]; last: string | null; jump: boolean }>({ back: [], forward: [], last: null, jump: false });
  useEffect(() => {
    const h = history.current;
    if (trashView || h.last === current.id) return;
    if (h.last !== null && !h.jump) { h.back.push(h.last); h.forward = []; }
    h.jump = false;
    h.last = current.id;
  }, [current.id, trashView]);
  function go(direction: 'back' | 'forward') {
    const h = history.current;
    // From the trash or the Transfers page, Back returns to the folder.
    if (direction === 'back' && (trashView || transfers?.active) && h.last) {
      h.jump = true;
      navigate(h.last);
      return;
    }
    const target = (direction === 'back' ? h.back : h.forward).pop();
    if (!target) return;
    if (h.last) (direction === 'back' ? h.forward : h.back).push(h.last);
    h.jump = true;
    navigate(target);
  }

  // The mouse's side buttons and Alt+arrows go back and forward, as in
  // Windows Explorer. The WebView's own page history is never used.
  const goRef = useRef(go);
  goRef.current = go;
  useEffect(() => {
    function side(event: MouseEvent) {
      if (event.button === 3 || event.button === 4) event.preventDefault();
    }
    function release(event: MouseEvent) {
      if (event.button !== 3 && event.button !== 4) return;
      event.preventDefault();
      if (!document.querySelector('dialog[open]')) goRef.current(event.button === 3 ? 'back' : 'forward');
    }
    function keys(event: KeyboardEvent) {
      if (!event.altKey || (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight')) return;
      event.preventDefault();
      if (!document.querySelector('dialog[open]')) goRef.current(event.key === 'ArrowLeft' ? 'back' : 'forward');
    }
    window.addEventListener('mousedown', side);
    window.addEventListener('mouseup', release);
    window.addEventListener('auxclick', side);
    window.addEventListener('keydown', keys);
    return () => {
      window.removeEventListener('mousedown', side);
      window.removeEventListener('mouseup', release);
      window.removeEventListener('auxclick', side);
      window.removeEventListener('keydown', keys);
    };
  }, []);

  function open(entry: Entry) {
    if (trashView || isUploading(entry)) return;
    if (entry.kind === 'folder') navigate(entry.id);
    else activate?.(entry.id);
  }

  /** What the list's rows and the grid's cells have in common. */
  const entryState = (entry: Entry) => ({
    'data-selected': isSelected(entry.id),
    'data-drop': entry.kind === 'folder' && highlight === entry.id,
    'data-dragging': drag?.ids.includes(entry.id),
    'data-uploading': isUploading(entry) || undefined,
  });
  const entryButton = (entry: Entry, index: number) => ({
    className: 'entry-name',
    'aria-pressed': isSelected(entry.id),
    'data-row-index': index,
    tabIndex: index === focusable ? 0 : -1,
    'data-folder-id': entry.kind === 'folder' && !trashView ? entry.id : undefined,
    onFocus: () => setRoving({ key: listKey, id: entry.id }),
    onPointerDown: (event: ReactPointerEvent) => { if (!isUploading(entry) && event.target !== event.currentTarget) start(event, entry); },
    onClick: (event: ReactMouseEvent) => { pendingFocus.current = null; if (!consumeClick() && !bandClick.current) choose(entry, event); },
    onDoubleClick: (event: ReactMouseEvent) => { if (event.target !== event.currentTarget) open(entry); },
  });
  /** A folder's size is a sum: dimmer than those of the files. */
  const sizeCell = (entry: Entry) => {
    if (entry.kind === 'file') return <td className="numeric">{size(entry.bytes)}</td>;
    const known = folderSizes?.get(entry.id);
    return <td className="numeric muted">{known ? size(known.bytes) : ''}</td>;
  };
  const renameField = (entry: Entry) => <RenameField name={entry.name} folder={entry.kind === 'folder'} done={(name, restoreFocus) => {
    if (restoreFocus) {
      pendingFocus.current = { kind: 'row', key: listKey, id: entry.id };
      rows.frame.current?.focus({ preventScroll: true });
    }
    rename?.(entry.id, name);
  }} />;
  const cells = grid ? gridCells(fileView, 0, rows.textSize) : null;
  const gridStyle = cells ? {
    height: layout.height + 2 * GRID_EDGE.y, paddingTop: GRID_EDGE.y + roomAbove, gridTemplateColumns: `repeat(${layout.columns}, minmax(0, 1fr))`,
    '--cell-height': `${rowHeight}px`, '--art': `${cells.art}px`, '--name-height': `${cells.nameHeight}px`, '--divider-height': `${Math.ceil(rows.textSize * 2.6)}px`,
  } as CSSProperties : undefined;

  const searchLabel = live ? t('explorer.searchArchive') : t('explorer.searchIn', { folder: folderName(current) });
  const SortIcon = ascending ? ArrowUp : ArrowDown;
  return (
    <TopFolder.Provider value={root.id}>
    <div className={`app-shell${details ? ' with-details' : ''}${drag ? ' dragging' : ''}`} style={{ '--side': `${sideWidth}px`, '--details': `${detailsWidth}px` } as CSSProperties}>
      <header className="addressbar">
        <Tooltips />
        <button className="icon-button" aria-label={t('explorer.back')} data-tip={t('explorer.backTip')} disabled={!history.current.back.length && !((trashView || transfers?.active) && history.current.last)} onClick={() => go('back')}><ArrowLeft aria-hidden="true" /></button>
        <button className="icon-button" aria-label={t('explorer.forward')} data-tip={t('explorer.forwardTip')} disabled={!history.current.forward.length} onClick={() => go('forward')}><ArrowRight aria-hidden="true" /></button>
        <button className="icon-button" aria-label={t('explorer.up')} data-tip={t('explorer.up')} disabled={!current.parentId || trashView} onClick={() => current.parentId && navigate(current.parentId)}><ArrowUp aria-hidden="true" /></button>
        <button className="icon-button" aria-label={t('explorer.refresh')} data-tip={t('explorer.refresh')} disabled={!reload} onClick={reload}><RotateCw aria-hidden="true" /></button>
        <nav className="breadcrumbs" aria-label={t('explorer.path')} ref={crumbBox}>
          {crumbsHidden > 0 && !trashView && !transfers?.active && <More label={t('explorer.parents')} className="crumb-more" items={(done) => path.slice(0, crumbsHidden).map((folder) =>
            <button key={folder.id} type="button" role="menuitem" onClick={() => { done(); navigate(folder.id); }}><FolderIcon saved={isOwnFolder(folder, root.id)} empty={folder.empty} />{folderName(folder)}</button>)} />}
          <div className="crumbs" ref={crumbList}>
            {transfers?.active ? <span><h1 aria-current="location">{t('explorer.transfers')}</h1></span> : trashView ? <span><h1 aria-current="location">{t('explorer.trash')}</h1></span> : path.map((folder, index) => <span key={folder.id}>
              {index > 0 && <ChevronRight aria-hidden="true" />}
              {folder.id === current.id ? <h1 aria-current="location">{folderName(folder)}</h1>
                : <button data-folder-id={folder.id} data-drop={highlight === folder.id} onClick={() => navigate(folder.id)}>{folderName(folder)}</button>}
            </span>)}
          </div>
        </nav>
        <label className="search">
          <input type="search" aria-label={searchLabel} placeholder={searchLabel} value={query} maxLength={live ? 250 : undefined} onChange={(event) => search(event.target.value)} />
          <Search aria-hidden="true" />
        </label>
      </header>

      <div className="commandbar">
        {editor ?? <Commands label={t('commands.label')}>
          <button className="command" disabled><FolderPlus aria-hidden="true" />{t('commands.newFolder')}</button>
          <button className="command" disabled><Upload aria-hidden="true" />{t('commands.upload')}</button>
          <span className="separator" />
          <button className="command" disabled><Download aria-hidden="true" />{t('commands.download')}</button>
          <button className="command icon-only" disabled data-tip={t('commands.delete')}><Trash2 aria-hidden="true" /><span className="sr-only">{t('commands.delete')}</span></button>
        </Commands>}
        <ViewMenu view={fileView} setView={(view) => { setFileView(view); saveFileView(view); }} disabled={transfers?.active}
          sortKey={sortKey} descending={descending} sortBy={sortBy} />
        <button className="command details-toggle" aria-pressed={details} onClick={() => setDetails((value) => !value)}><PanelRight aria-hidden="true" />{t('explorer.details')}</button>
      </div>

      <aside className="sidebar">
        <PaneResize pane={SIDEBAR} width={sideWidth} resize={resizeSidebar} className="sidebar-resize" label={t('explorer.sidebarWidth')} tip={t('explorer.sidebarWidthTip')} />
        {archives}
        <nav className="folder-nav" aria-label={t('explorer.folders')}>
          <ul><FolderBranch folder={root} active={trashView || transfers?.active ? '' : current.id} highlight={highlight} {...tree} /></ul>
          {transfers && <button className="trash" aria-current={transfers.active ? 'page' : undefined} onClick={transfers.open}>
            <ArrowUpDown aria-hidden="true" />{t('explorer.transfers')}{transfers.count > 0 && <span className="nav-badge" aria-label={t('explorer.waiting', { count: transfers.count })}>{transfers.count}</span>}
          </button>}
          <button className="trash" disabled={!openTrash} aria-current={trashView && !transfers?.active ? 'page' : undefined} onClick={openTrash}><Trash2 aria-hidden="true" />{t('explorer.trash')}</button>
        </nav>
        <div className="sidebar-footer">
          <div className="mode-indicator" data-connection={connection}><span /> {mode ?? (live ? t('explorer.readOnly') : t('explorer.demo'))}</div>
          {settings && <button className="nav-button" onClick={settings}><Settings aria-hidden="true" />{t('common.settings')}
            {syncMark === 'running' && <Loader2 className="spinning nav-mark" role="img" aria-label={t('sync.markRunning')} />}
            {syncMark === 'paused' && <span className="nav-badge attention" role="img" aria-label={t('sync.markPaused')}>!</span>}
          </button>}
          {switchArchive && <button className="nav-button" onClick={switchArchive}>{t('common.switchArchive')}</button>}
        </div>
      </aside>

      <main className="file-pane" aria-label={t('explorer.content')} data-folder-id={trashView ? undefined : current.id}
        data-drop={!trashView && !drag && dropTarget === current.id}>
        {/* Files from the system over the open folder: drawn above the list,
            so no column header or row hides any part of it. */}
        {!trashView && !drag && dropTarget === current.id && <div className="drop-overlay" aria-hidden="true">
          <div className="drop-card"><Upload aria-hidden="true" /><span>{t('explorer.dropHere', { folder: current.parentId === null && archiveName ? archiveName : folderName(current) })}</span></div>
        </div>}
        {notice}
        {transfers?.active ? <div className="table-frame">{transfers.view}</div> : <div className="table-frame" data-file-list ref={rows.frame}
          role="region" aria-busy={loading || loadingMore || undefined} aria-label={t('explorer.content')}
          tabIndex={entryStart < entryEnd ? -1 : 0}
          // Focus rings in the list only after keys, never after the mouse:
          // a click or a drag focuses rows and the list itself by code.
          onKeyDown={(event) => { delete event.currentTarget.dataset.pointer; listKeys(event); }}
          onPointerDown={(event) => {
            const frame = event.currentTarget;
            frame.dataset.pointer = '';
            if (!selectMany || event.button !== 0 || !(event.target instanceof Element)) return;
            // The empty part of a name cell starts the band too; the name
            // and its icon drag the entries, as in File Explorer.
            const name = event.target.closest('.entry-name');
            if (event.target !== name && event.target.closest('button, input, a, thead, .table-empty')) return;
            // The scrollbars belong to the list, not to its content.
            const box = frame.getBoundingClientRect();
            if (event.clientX >= box.left + frame.clientLeft + frame.clientWidth
              || event.clientY >= box.top + frame.clientTop + frame.clientHeight) return;
            const button = event.target.closest('tr, .grid-cell')?.querySelector<HTMLElement>('[data-row-index]');
            pressed.current = button ? shown[Number(button.dataset.rowIndex)] ?? null : null;
            const start = contentPoint(frame, event.clientX, event.clientY);
            band.current = {
              startX: start.x, startY: start.y, pointerX: event.clientX, pointerY: event.clientY, moved: false,
              base: event.ctrlKey || event.metaKey ? new Set(selectedIds ?? []) : null,
              entry: button ? shown[Number(button.dataset.rowIndex)] ?? null : null,
              keys: { ctrlKey: event.ctrlKey, shiftKey: event.shiftKey, metaKey: event.metaKey }, timer: null,
            };
            event.preventDefault();
            try { frame.setPointerCapture(event.pointerId); } catch { /* a pointer already gone: no capture */ }
            (button ?? frame).focus({ preventScroll: true });
          }}
          onPointerMove={(event) => {
            const state = band.current;
            if (!state) return;
            // The release went elsewhere (a click that activated the window,
            // a menu): the band ends where it is.
            if ((event.buttons & 1) === 0) { endBand(event.currentTarget, event.pointerId, false); return; }
            state.pointerX = event.clientX;
            state.pointerY = event.clientY;
            if (!state.moved) {
              const frame = event.currentTarget;
              const now = contentPoint(frame, event.clientX, event.clientY);
              if (Math.hypot(now.x - state.startX, now.y - state.startY) < BAND_START) return;
              state.moved = true;
              rangeStart.current = null;
              // Past the top or bottom edge the list scrolls by itself.
              state.timer = window.setInterval(() => {
                const current = band.current;
                if (!current) return;
                const edges = frame.getBoundingClientRect();
                const step = edgeScroll(current.pointerY, edges.top, edges.bottom);
                if (step === 0) return;
                frame.scrollTop += step;
                drawBand.current();
              }, 16);
            }
            drawBand.current();
          }}
          onPointerUp={(event) => endBand(event.currentTarget, event.pointerId, true)}
          // A double click on a row outside its name text opens it as well.
          onDoubleClick={(event) => {
            const name = event.target instanceof Element ? event.target.closest('.entry-name') : null;
            if (name && event.target !== name) return;
            if (pressed.current) open(pressed.current);
          }}
          onPointerCancel={(event) => endBand(event.currentTarget, event.pointerId, false)}
          onLostPointerCapture={(event) => { if (band.current?.moved) endBand(event.currentTarget, event.pointerId, false); }}
          onContextMenu={(event) => {
            if (!contextMenu) return;
            event.preventDefault();
            const row = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-row-index]') : null;
            const entry = row ? shown[Number(row.dataset.rowIndex)] : undefined;
            if (entry) {
              const only = selectionForMenu(selectedIds ?? new Set(selectedId ? [selectedId] : []), entry.id);
              if (only) { if (selectMany) selectMany(only, entry.id); else select(entry.id); }
              row?.focus({ preventScroll: true });
            } else {
              select(null);
            }
            setMenu({ x: event.clientX, y: event.clientY, kind: entry ? 'entries' : 'empty' });
          }}
          onBlur={(event) => {
            if (event.relatedTarget instanceof Node && !event.currentTarget.contains(event.relatedTarget)) pendingFocus.current = null;
            // Leaving the list: coming back with Tab shows the ring again.
            if (!(event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget))) delete event.currentTarget.dataset.pointer;
          }}>
          {grid ? <div className="file-grid" data-view={fileView} data-fit={previewSetting.fit} style={gridStyle}>
            <span className="text-probe" aria-hidden="true" />
            {shown.slice(entryStart, entryEnd).flatMap((entry, offset) => {
              const index = entryStart + offset;
              const art = <GridArt entry={entry} picture={pictureOf(entry)} />;
              const cell = <div key={entry.id} className="grid-cell" {...entryState(entry)}>
                {entry.id === renaming && rename ? <div className="entry-name editing">{art}{renameField(entry)}</div>
                  : <button {...entryButton(entry, index)} data-tip={infoTip(entry, true)} data-tip-at="pointer">
                    {art}<span className="grid-name"><MarkedName name={entry.name} range={matches?.get(entry.id)} /></span></button>}
              </div>;
              return dividerShown && index === layout.divider
                ? [<div key="search-divider" className="search-divider">{t('explorer.containing', { text: query.trim() })}</div>, cell] : [cell];
            })}
          </div> : <table style={{ ...columnWidths(!!live, rows.textSize), '--file-row-height': `${rowHeight}px` } as CSSProperties}>
            <thead><tr>
              {live ? <>
                <SortHeader label={t('explorer.columns.name')} column="name" current={sortKey} descending={descending} sortBy={sortBy} />
                <SortHeader label={t('explorer.columns.type')} column="type" current={sortKey} descending={descending} sortBy={sortBy} />
                <SortHeader label={t('explorer.columns.size')} column="size" current={sortKey} descending={descending} sortBy={sortBy} />
                <SortHeader label={t('explorer.columns.uploaded')} column="uploaded" current={sortKey} descending={descending} sortBy={sortBy} />
                <th scope="col">{t('explorer.columns.copy')}</th>
              </> : <>
                <th scope="col" aria-sort={ascending ? 'ascending' : 'descending'}>{sort ? <button className="sort" onClick={sort}>{t('explorer.columns.name')} <SortIcon aria-hidden="true" /></button> : <span className="sort">{t('explorer.columns.name')} <SortIcon aria-hidden="true" /></span>}</th>
                <th scope="col">{t('explorer.columns.modified')}</th>
                <th scope="col">{t('explorer.columns.type')}</th>
                <th scope="col">{t('explorer.columns.size')}</th>
                <th scope="col">{t('explorer.columns.status')}</th>
              </>}
            </tr></thead>
            <tbody>
              {roomAbove > 0 && <tr className="spacer" aria-hidden="true" style={{ height: roomAbove }}><td colSpan={5} /></tr>}
              {shown.slice(entryStart, entryEnd).flatMap((entry, offset) => {
                const index = entryStart + offset;
                const row = entry.id === renaming && rename ? <tr key={entry.id} data-selected>
                <td><div className="entry-name editing"><EntryIcon entry={entry} />{renameField(entry)}</div></td>
                {!live && <td />}
                <td className="muted">{kindLabel(entry)}</td>
                {sizeCell(entry)}
                {live && <td className="muted">{uploaded(entry)}</td>}
                <td>{entry.kind === 'file' ? <FileStatus status={entry.status} /> : ''}</td>
              </tr> : <tr key={entry.id} {...entryState(entry)}>
                <td><button {...entryButton(entry, index)} title={infoTip(entry)}>
                  <EntryIcon entry={entry} /><span><MarkedName name={entry.name} range={matches?.get(entry.id)} /></span>
                </button></td>
                {!live && <td>{entry.modified ? date.format(new Date(entry.modified)).replace(', ', ' ') : ''}</td>}
                <td className="muted">{kindLabel(entry)}</td>
                {sizeCell(entry)}
                {live && <td className="muted">{uploaded(entry)}</td>}
                <td>{entry.kind === 'file' ? <FileStatus status={entry.status} /> : ''}</td>
              </tr>;
                return dividerShown && index === layout.divider ? [divider, row] : [row];
              })}
              {roomBelow > 0 && <tr className="spacer" aria-hidden="true" style={{ height: roomBelow }}><td colSpan={5} /></tr>}
            </tbody>
          </table>}
          {bandBox && <div className="rubber-band" aria-hidden="true" style={bandBox} />}
          {loading ? <p className="table-empty" role="status">{t('explorer.reading')}</p> : error ? <div className="table-empty"><p role="alert">{error}</p><button className="action" onClick={reload}>{t('common.reload')}</button></div> : shown.length === 0 && <div className="table-empty"><FolderOpen aria-hidden="true" /><p>{query.trim() ? t('explorer.noResults') : trashView ? t('explorer.trashEmpty') : t('explorer.folderEmpty')}</p>{editor && !trashView && !query.trim() && <p className="hint">{t('explorer.dropHint')}</p>}</div>}
        </div>}
      </main>

      {details && <PaneResize pane={DETAILS} width={detailsWidth} resize={resizeDetails} className="details-resize"
        label={t('explorer.detailsWidth')} tip={t('explorer.detailsWidthTip')} room={detailsRoom} />}
      {details && <Details entry={count > 1 ? undefined : picked} folderSize={picked && folderSizes?.get(picked.id)} many={count > 1 ? count : 0} clear={() => select(null)} download={download} versions={versions} playFrom={playFrom} onPlaying={setPlaying}
        locate={live && query.trim() && picked ? () => navigate(picked.parentId!) : undefined} />}

      <footer className="statusbar">
        <span aria-live="polite">{!loading && !error && !transfers?.active && <>{t('explorer.items', { count: total ?? shown.length })}{count > 0 && ` - ${t('explorer.selected', { count })}`}</>}</span>
        {loadingMore && <span role="status">{t('explorer.readingMore')}</span>}
      </footer>

      {menuItems && menuItems.length > 0 && <ContextMenu x={menu!.x} y={menu!.y} label={t('explorer.menu')} items={menuItems}
        close={(restoreFocus) => {
          setMenu(null);
          if (restoreFocus) rows.frame.current?.querySelector<HTMLElement>('[data-row-index][tabindex="0"]')?.focus({ preventScroll: true });
        }} />}
      {drag && <div className="drag-ghost" style={{ left: drag.x + 14, top: drag.y + 10 }}>
        {drag.over && !drag.ids.includes(drag.over) ? t('explorer.moveTo') : t('explorer.move')} - {drag.name}
      </div>}
    </div>
    </TopFolder.Provider>
  );
}
