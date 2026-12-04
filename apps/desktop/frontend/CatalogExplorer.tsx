import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import type { CatalogFile, Entry, Folder } from './demo';
import { EditBar, TrashBar } from './EditBar';
import { Transfers } from './Transfers';
import { Explorer, folderAt } from './Explorer';
import { downloadCount, startDownloads, useDownloadQueue, useDownloads } from './downloads';
import { downloadItem } from './EditBar';
import { connectionLabel, editable, openCommand, type Live } from './live';
import { sorter, t } from './i18n';
import { useDelayed } from './Setup';
import { errorText, toUserError } from './i18n/errors';

export type Source = { account: string; vault: string };

/** Columns the file list can be ordered by; folders always come first. */
export type SortKey = 'name' | 'type' | 'size' | 'uploaded';
type Query = { folder: string | null; prefix: string; cursor: string | null; trash: boolean; sort: SortKey; descending: boolean };

type WireFile = Omit<CatalogFile, 'status'> & { availability: CatalogFile['status'] | null };
type WireView = { path: Folder[]; entries: (Folder | WireFile)[]; next: string | null; total: number | null };
type View = { path: Folder[]; entries: Entry[]; next: string | null; total: number | null };

const collator = sorter({ numeric: true, sensitivity: 'base' });

export function CatalogExplorer({ source, switchArchive, settings, live, archives }: { source: Source; switchArchive?: () => void; settings?: () => void; live?: Live; archives?: React.ReactNode }) {
  const [request, setRequest] = useState<Query>({ folder: null, prefix: '', cursor: null, trash: false, sort: 'name', descending: false });
  const [view, setView] = useState<View | null>(null);
  const [loading, setLoading] = useState(true);
  // Scrolling to the end reads the next page and adds it below.
  const [loadingMore, setLoadingMore] = useState(false);
  const appendNext = useRef(false);
  const [error, setError] = useState<string | null>(null);
  // The first page usually arrives at once: the reading card only for a slow one.
  const slowFirstPage = useDelayed(!view && !error, 700);
  // The selection (Ctrl, Shift, Ctrl+A) and its focus, the entry clicked last.
  const [selection, setSelection] = useState<{ ids: ReadonlySet<string>; focus: string | null }>(() => ({ ids: new Set(), focus: null }));
  const selectedId = selection.focus;
  const select = (id: string | null) => setSelection({ ids: new Set(id ? [id] : []), focus: id });
  const selectMany = (ids: string[], focus: string | null) => setSelection({ ids: new Set(ids), focus });
  const [renaming, setRenaming] = useState<string | null>(null);
  const [showTransfers, setShowTransfers] = useState(false);
  // The folder tree of the last folder view: the trash and search views
  // list other entries, so the tree keeps showing the folders seen last.
  const lastTree = useRef<{ path: Folder[]; branches: Map<string, Folder[]> } | null>(null);
  // Subfolders of every folder seen in this archive, for the tree.
  const known = useRef(new Map<string, Folder[]>());
  // Folders outside the current path that the user opened in the tree.
  const [opened, setOpened] = useState<ReadonlySet<string>>(() => new Set());
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set());
  const generation = live?.catalogGeneration;
  const loaded = useRef(generation);
  const [dropNotice, setDropNotice] = useState<string | null>(null);
  useDownloadQueue(live);
  useDownloads();
  // Read by the drop handler, which outlives a single render.
  const target = useRef<{ folder: string | null; editable: boolean }>({ folder: null, editable: false });
  const send = live?.send;
  const onDrop = live?.onDrop;

  // Files dropped from Windows go to the folder under the pointer, or to the
  // folder shown; the target is fixed at the moment of the drop.
  useEffect(() => {
    if (!onDrop || !send) return;
    onDrop((drop) => {
      const { folder, editable: canDrop } = target.current;
      if (!canDrop || !folder) {
        setDropNotice(t('explorer.dropNeedsArchive'));
        window.setTimeout(() => setDropNotice(null), 5000);
        return;
      }
      void send({ command: 'import_paths', paths: drop.paths, parent: folderAt(drop.x, drop.y) ?? folder });
    });
    return () => onDrop(null);
  }, [onDrop, send]);

  // A confirmed edit changed the catalog: reload the current folder.
  useEffect(() => {
    if (generation === undefined || generation === loaded.current) return;
    loaded.current = generation;
    setRequest((previous) => ({ ...previous, cursor: null }));
  }, [generation]);

  useEffect(() => {
    let active = true;
    const prefix = request.prefix.trim();
    const timer = window.setTimeout(() => {
      const appending = appendNext.current;
      appendNext.current = false;
      void invoke<WireView>('catalog_view', { request: { ...request, prefix: prefix || null, source } }).then((result) => {
        if (!active) return;
        const entries = result.entries.map((entry): Entry => entry.kind === 'folder' ? entry : { ...entry, status: entry.availability ?? 'unknown' });
        // A further page while scrolling is added below the rows loaded.
        // Only the first page carries the folder's total: later pages keep it.
        setView((previous) => appending && previous ? { ...result, entries: [...previous.entries, ...entries], total: previous.total } : { ...result, entries });
        setLoading(false);
        setLoadingMore(false);
      }, (reason: unknown) => {
        if (!active) return;
        setError(errorText(toUserError(reason)));
        setLoading(false);
        setLoadingMore(false);
      });
    }, prefix && !request.cursor ? 250 : 0);
    return () => { active = false; window.clearTimeout(timer); };
  }, [request, source]);


  function load(next: Query) {
    setShowTransfers(false);
    select(null);
    setLoading(true);
    setError(null);
    setRequest(next);
  }

  function navigate(id: string) {
    setCollapsed(new Set());
    // The chosen order stays while moving between folders, as in Explorer.
    load({ ...request, folder: id, prefix: '', cursor: null, trash: false });
  }

  function toggle(id: string) {
    // A folder on the current path collapses; any other opens or closes.
    const onPath = (lastTree.current?.path ?? view?.path ?? []).some((folder) => folder.id === id);
    if (!onPath) {
      setOpened((previous) => {
        const next = new Set(previous);
        if (next.has(id)) next.delete(id);
        else next.add(id);
        return next;
      });
      return;
    }
    setCollapsed((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function first() { load({ ...request, cursor: null }); }

  /** A click on a column header orders by it; a second click reverses. */
  function sortBy(sort: SortKey) {
    // Same folder, new order: the rows stay on screen until the new page
    // arrives and replaces them, without the empty "reading" state.
    setRequest({ ...request, cursor: null, sort, descending: request.sort === sort ? !request.descending : false });
  }

  /** The next page, appended: the selection and the rows above stay. */
  function more() {
    if (!view?.next || loadingMore) return;
    appendNext.current = true;
    setLoadingMore(true);
    setRequest({ ...request, cursor: view.next });
  }

  function openTrash() {
    setCollapsed(new Set());
    load({ ...request, folder: null, prefix: '', cursor: null, trash: true });
  }

  if (!view && !error && !slowFirstPage) return <main className="catalog-launcher" />;
  if (!view) return <main className="catalog-launcher"><section className="catalog-card">
    <h1>{t('explorer.localArchive')}</h1>
    {error ? <p role="alert">{error}</p> : <p role="status">{t('explorer.openingReadOnly')}</p>}
    <div className="actions">
      {error && <button className="action" onClick={first}>{t('common.reload')}</button>}
      {switchArchive && <button className="action" onClick={switchArchive}>{t('common.switchArchive')}</button>}
      {settings && <button className="action" onClick={settings}>{t('common.settings')}</button>}
    </div>
  </section></main>;

  const shown = loading || error ? [] : view.entries;
  const folderView = !request.prefix.trim() && !request.trash;
  let treePath: Folder[] = view.path;
  let branches = known.current;
  if (folderView && !loading && !error) {
    // The tree remembers the folders seen so far, as Explorer does: going
    // into a folder keeps its siblings, and the folder shown is up to date.
    for (const folder of view.path.slice(1)) {
      if (folder.parentId === null) continue;
      const siblings = (known.current.get(folder.parentId) ?? []).filter((item) => item.id !== folder.id);
      known.current.set(folder.parentId, [...siblings, folder].sort((a, b) => collator.compare(a.name, b.name)));
    }
    // The tree is always by name, whatever order the list uses.
    known.current.set(view.path.at(-1)!.id, shown.filter((entry): entry is Folder => entry.kind === 'folder')
      .sort((a, b) => collator.compare(a.name, b.name)));
    branches = known.current;
    lastTree.current = { path: view.path, branches };
  } else if (lastTree.current) {
    // Trash, search or loading: keep the tree of the last folder view.
    treePath = lastTree.current.path;
    branches = lastTree.current.branches;
  }
  const expanded = new Set([...treePath.filter((folder) => !collapsed.has(folder.id)).map((folder) => folder.id), ...opened]);

  const canEdit = editable(live, source.vault);
  const selectedEntry = shown.find((entry) => entry.id === selectedId);
  // Only entries on this page count: a selection never acts on rows unseen.
  const selectedEntries = shown.filter((entry) => selection.ids.has(entry.id));
  target.current = { folder: request.trash || request.prefix.trim() ? null : view.path.at(-1)!.id, editable: canEdit };
  const hover = live?.hover;
  const dropTarget = hover && canEdit && target.current.folder ? folderAt(hover.x, hover.y) ?? target.current.folder : null;
  // The Transfers page shows the commands of the folder, never the trash ones.
  const editor = !canEdit || !live ? undefined : request.trash && !showTransfers
    ? <TrashBar live={live} selected={selectedEntry} many={selectedEntries} empty={!loading && !error && shown.length === 0} />
    : <EditBar live={live} folder={view.path.at(-1)!} selected={selectedEntry} many={selectedEntries} rename={setRenaming} />;
  return <Explorer live path={view.path} trashView={request.trash} openTrash={openTrash}
    mode={dropNotice ?? (canEdit ? connectionLabel(live) : undefined)}
    connection={canEdit ? live?.status?.snapshot?.connection : undefined}
    activate={canEdit && live ? (id) => void live.send(openCommand(id)) : undefined}
    moveTo={canEdit && live && !request.prefix.trim() ? (nodes, parent) => void live.send({ command: 'move', nodes, parent }) : undefined}
    download={canEdit && live ? (id) => {
      const entry = shown.find((item) => item.id === id);
      if (entry) startDownloads(live, [downloadItem(entry)]);
    } : undefined}
    dropTarget={dropTarget}
    archives={archives}
    transfers={live && canEdit ? {
      open: () => { select(null); setShowTransfers(true); },
      active: showTransfers,
      count: (live.status?.snapshot?.pending_operations ?? 0) + (live.status?.snapshot?.interrupted_jobs ?? 0) + downloadCount(),
      view: <Transfers live={live} />,
    } : undefined}
    renaming={canEdit && !request.trash ? renaming : null}
    rename={(node, name) => { setRenaming(null); if (live && name) void live.send({ command: 'rename', node, name }); }}
    editor={editor} shown={shown} selectedId={selectedId} select={select} selectedIds={selection.ids} selectMany={selectMany}
    sortKey={folderView ? request.sort : undefined} descending={request.descending} sortBy={folderView ? sortBy : undefined}
    query={request.prefix} search={(prefix) => load({ ...request, prefix, cursor: null })}
    navigate={navigate} toggle={toggle} folders={(id) => branches.get(id) ?? []} expanded={expanded}
    switchArchive={switchArchive} settings={settings} more={view.next && !loading && !error ? more : undefined} loadingMore={loadingMore} total={view.total}
    reload={first} loading={loading} error={error} />;
}
