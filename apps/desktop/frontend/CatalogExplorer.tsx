import { invoke } from '@tauri-apps/api/core';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { catalogDropFolder } from './catalogDrop';
import { canAppendCatalogPage, sameCatalogList, type CatalogQuery, type SortKey } from './catalogPaging';
import type { CatalogFile, Entry, Folder } from './demo';
import { EditBar, TrashBar, type EditActions, type TrashActions } from './EditBar';
import { Transfers } from './Transfers';
import { Explorer, folderAt } from './Explorer';
import { ForkNotice, queuedTotal } from './ForkNotice';
import { LeftOutDialog } from './LeftOutDialog';
import type { LeftOutEntry } from './leftOut';
import { startDownloads } from './downloads';
import { transferCount } from './importProgress';
import { ChatsDialog } from './ChatsDialog';
import { onReadSaved, readChats, readSaved } from './readSaved';
import { SavedDialog } from './SavedDialog';
import { VersionsDialog } from './VersionsDialog';
import { downloadItem } from './EditBar';
import { blocking, connectionLabel, downloadDir, editable, offline, openCommand, type Live } from './live';
import type { MenuItem, MenuKind } from './listMenu';
import { t } from './i18n';
import { mark, working, type SyncStatus } from './sync';
import { OWN_FOLDERS } from './savedFiles';
import type { FolderPage } from './sidebarPages';
import { listedSizes, readSizes, sizesToRead, withSizes, type KnownSize, type SizesAnswer } from './folderSizes';
import { insideStart } from './searchGroups';
import { useDelayed } from './Setup';
import { isUploading, withUploads, type Uploading } from './uploadRows';
import { pastesFiles } from './pasteFiles';
import { archiveTitle } from './Archives';
import { errorText, toUserError } from './i18n/errors';

export type Source = { account: string; vault: string };

export type { SortKey } from './catalogPaging';

type Highlight = readonly [number, number];
type WireFile = Omit<CatalogFile, 'status'> & { availability: CatalogFile['status'] | null };
type WireView = {
  path: Folder[]; entries: ((Folder | WireFile) & { highlight?: Highlight | null })[];
  next: string | null; total: number | null; insideFrom?: number | null;
  uploading?: Uploading[];
};
type View = {
  path: Folder[]; entries: Entry[]; next: string | null; total: number | null; query: CatalogQuery;
  /** Search results: the entry that starts the names containing the text further on. */
  insideAt: number | null;
  highlights: ReadonlyMap<string, Highlight>;
  /** New files still uploading into this folder (first page). */
  uploading: Uploading[];
  /** The request of the first page: a new one each time the list is read again. */
  round: CatalogQuery;
};

export function CatalogExplorer({ source, switchArchive, settings, live, archives, notice }: { source: Source; switchArchive?: () => void; settings?: () => void; live?: Live; archives?: React.ReactNode; notice?: React.ReactNode }) {
  const generation = live?.catalogGeneration ?? 0;
  const [request, setRequest] = useState<CatalogQuery>({
    folder: null, prefix: '', cursor: null, trash: false, sort: 'name', descending: false, generation,
  });
  const [view, setView] = useState<View | null>(null);
  const [loading, setLoading] = useState(true);
  // Scrolling to the end reads the next page and adds it below.
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The first page usually arrives at once: the reading card only for a slow one.
  const slowFirstPage = useDelayed(!view && !error, 700);
  // The selection (Ctrl, Shift, Ctrl+A) and its focus, the entry clicked last.
  const [selection, setSelection] = useState<{ ids: ReadonlySet<string>; focus: string | null }>(() => ({ ids: new Set(), focus: null }));
  const selectedId = selection.focus;
  const select = (id: string | null) => setSelection({ ids: new Set(id ? [id] : []), focus: id });
  const selectMany = (ids: string[], focus: string | null) => setSelection({ ids: new Set(ids), focus });
  const [renaming, setRenaming] = useState<string | null>(null);
  // The file whose versions are listed in a window (#115).
  const [versionsOf, setVersionsOf] = useState<{ id: string; name: string } | null>(null);
  // Whether the files of the Saved Messages are being chosen.
  const [savedOpen, setSavedOpen] = useState(false);
  const savedOn = useSyncExternalStore(onReadSaved, readSaved);
  // The same, for a chat the user chooses.
  const [chatsOpen, setChatsOpen] = useState(false);
  const chatsOn = useSyncExternalStore(onReadSaved, readChats);
  const [showTransfers, setShowTransfers] = useState(false);
  // STORAGE-03, phase 3: the window of the changes a realignment left out.
  // It opens by itself after a realignment that left some out, and from
  // Transfers; the list is read again each time it opens.
  // `asked` is the list read before this opening: the window waits for a newer one.
  const [leftOut, setLeftOut] = useState<{ asked: number } | null>(null);
  const leftOutRead = live?.lastOk.left_out;
  const openLeftOut = useCallback(() => setLeftOut({ asked: leftOutRead?.id ?? -1 }), [leftOutRead]);
  const realigned = live?.lastOk.realign_vault;
  const seenRealign = useRef(realigned?.id ?? null);
  useEffect(() => {
    if (!realigned || realigned.id === seenRealign.current) return;
    seenRealign.current = realigned.id;
    if (((realigned.result as { left_out?: number } | null)?.left_out ?? 0) > 0) openLeftOut();
  }, [realigned, openLeftOut]);
  const leftOutOpen = leftOut !== null;
  const sendCommand = live?.send;
  const [leftOutSent, setLeftOutSent] = useState<number | null>(null);
  useEffect(() => {
    if (!leftOutOpen || !sendCommand) return;
    setLeftOutSent(null);
    void sendCommand({ command: 'left_out' }, setLeftOutSent).then((sent) => { if (!sent) setLeftOut(null); });
  }, [leftOutOpen, sendCommand]);
  // Not read: the window has nothing to show, and the notices say why.
  const leftOutRefused = leftOutOpen ? live?.results.find((item) => item.id === leftOutSent && !item.ok) : undefined;
  const notify = live?.notify;
  useEffect(() => {
    if (!leftOutRefused) return;
    setLeftOut(null);
    notify?.(t('leftOut.notRead', { error: errorText(leftOutRefused.error) }), leftOutRefused.error ?? undefined, true);
  }, [leftOutRefused, notify, t]);
  const leftOutList = leftOut && leftOutRead && leftOutRead.id > leftOut.asked
    ? leftOutRead.result as { vault_id?: string; entries?: LeftOutEntry[] } | null : null;
  const leftOutEntries = leftOutList && leftOutList.vault_id === source.vault ? leftOutList.entries ?? [] : null;
  const [lastFolderPath, setLastFolderPath] = useState<Folder[]>([]);
  const { account, vault } = source;
  const readFolders = useCallback((parent: string, cursor: string | null) =>
    invoke<FolderPage>('catalog_folders', { request: { source: { account, vault }, parent, cursor, first: OWN_FOLDERS } }),
  [account, vault]);
  // Folders outside the current path that the user opened in the tree.
  const [opened, setOpened] = useState<ReadonlySet<string>>(() => new Set());
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set());
  const [dropNotice, setDropNotice] = useState<string | null>(null);
  // Read by the drop handler, which outlives a single render.
  const target = useRef<{ folder: string | null; pending: boolean; elsewhere: boolean }>({ folder: null, pending: false, elsewhere: false });
  const send = live?.send;
  const onDrop = live?.onDrop;
  const folderView = !request.prefix.trim() && !request.trash;
  const currentPath = folderView && !loading && !error ? view?.path : undefined;
  useEffect(() => {
    if (currentPath) setLastFolderPath(currentPath);
  }, [currentPath]);
  const treePath = currentPath ?? lastFolderPath;
  const pathChildren = useMemo(() => new Map(
    treePath.flatMap((folder) => folder.parentId === null ? [] : [[folder.parentId, folder] as const]),
  ), [treePath]);
  const canEdit = editable(live, source.vault);
  // The automatic sync works while the window shows something else (#96).
  const [syncMark, setSyncMark] = useState<'running' | 'paused' | null>(null);
  const [syncing, setSyncing] = useState(false);
  // Asked again as soon as something is queued, not only every few seconds.
  const queued = (live?.status?.snapshot?.pending_operations ?? 0) > 0;
  useEffect(() => {
    if (!canEdit) { setSyncMark(null); return; }
    // An answer about another archive, arriving late, changes nothing.
    let live = true;
    const ask = () => void invoke<SyncStatus>('sync_status').then(
      (status) => { if (live) { setSyncMark(mark(status)); setSyncing(status.automatic && working(status.phase)); } },
      () => { if (live) { setSyncMark(null); setSyncing(false); } });
    setSyncMark(null);
    ask();
    const timer = window.setInterval(ask, 3000);
    return () => { live = false; window.clearInterval(timer); };
  }, [canEdit, source.vault, queued]);
  const dropFolder = canEdit && folderView && !loading && !error && view
    ? catalogDropFolder(request.folder, view.path)
    : null;
  const dropPending = canEdit && folderView && !error && dropFolder === null;

  useLayoutEffect(() => {
    // In search results or the trash there is no folder to upload into.
    target.current = { folder: dropFolder, pending: dropPending, elsewhere: canEdit && !folderView };
  }, [dropFolder, dropPending, canEdit, folderView]);

  // Files dropped from Windows go to the folder under the pointer, or to the
  // folder shown; the target is fixed at the moment of the drop.
  useEffect(() => {
    if (!onDrop || !send) return;
    onDrop((drop) => {
      const { folder, pending, elsewhere } = target.current;
      if (!folder) {
        setDropNotice(t(elsewhere ? 'explorer.dropNeedsFolder' : pending ? 'explorer.dropWaitingForFolder' : 'explorer.dropNeedsArchive'));
        window.setTimeout(() => setDropNotice(null), 5000);
        return;
      }
      void send({ command: 'import_paths', paths: drop.paths, parent: folderAt(drop.x, drop.y) ?? folder });
    });
    return () => onDrop(null);
  }, [onDrop, send]);

  // Ctrl+V outside a text field uploads the files copied in the system's
  // file manager into the open folder, as a drop there would.
  const pasteClipboard = useCallback(() => {
    if (!send) return;
      void invoke<string[]>('clipboard_paths').then((paths) => {
        if (paths.length === 0) return;
        const { folder, pending, elsewhere } = target.current;
        if (!folder) {
          setDropNotice(t(elsewhere ? 'explorer.dropNeedsFolder' : pending ? 'explorer.dropWaitingForFolder' : 'explorer.dropNeedsArchive'));
          window.setTimeout(() => setDropNotice(null), 5000);
          return;
        }
        void send({ command: 'import_paths', paths, parent: folder });
      }, () => undefined);
  }, [send]);
  useEffect(() => {
    function paste(event: KeyboardEvent) {
      const focused = event.target instanceof HTMLElement ? event.target : null;
      if (!pastesFiles({ ...pick(event), target: focused, dialogOpen: !!document.querySelector('dialog[open]') })) return;
      event.preventDefault();
      pasteClipboard();
    }
    window.addEventListener('keydown', paste);
    return () => window.removeEventListener('keydown', paste);
  }, [pasteClipboard]);
  const editActions = useRef<EditActions | null>(null);
  const trashActions = useRef<TrashActions | null>(null);

  // A confirmed edit changed the catalog: reload the current folder.
  useLayoutEffect(() => {
    if (generation === request.generation) return;
    setLoadingMore(false);
    setRequest((previous) => ({ ...previous, cursor: null, generation }));
  }, [generation, request.generation]);

  useLayoutEffect(() => {
    let active = true;
    const { folder, prefix: rawPrefix, cursor, trash, sort, descending } = request;
    const prefix = rawPrefix.trim();
    const timer = window.setTimeout(() => {
      void invoke<WireView>('catalog_view', { request: { folder, prefix: prefix || null, cursor, trash, sort, descending, source, first: OWN_FOLDERS } }).then((result) => {
        if (!active) return;
        const entries = result.entries.map((entry): Entry => entry.kind === 'folder' ? entry : { ...entry, status: entry.availability ?? 'unknown' });
        const marked = result.entries.flatMap((entry) => entry.highlight ? [[entry.id, entry.highlight] as const] : []);
        const page = {
          path: result.path, entries, next: result.next, total: result.total, query: request,
          insideAt: insideStart(null, result.insideFrom), highlights: new Map(marked),
          uploading: result.uploading ?? [], round: request,
        };
        setView((previous) => {
          if (cursor === null) return page;
          if (!previous || !canAppendCatalogPage(request, previous.query, previous.next)) return previous;
          // Later pages keep the total and the divider from the first ones.
          return {
            ...page, entries: [...previous.entries, ...entries], total: previous.total, round: previous.round,
            insideAt: insideStart({ count: previous.entries.length, at: previous.insideAt }, result.insideFrom),
            highlights: new Map([...previous.highlights, ...marked]),
            // Each page brings the uploads that belong among its rows.
            uploading: [...previous.uploading, ...page.uploading],
          };
        });
        setError(null);
        setLoading(false);
        setLoadingMore(false);
      }, (reason: unknown) => {
        if (!active) return;
        setError(errorText(toUserError(reason)));
        setLoading(false);
        setLoadingMore(false);
      });
    }, prefix && cursor === null ? 250 : 0);
    return () => { active = false; window.clearTimeout(timer); };
  }, [request, source]);


  // The list is shown at once; the sizes of its folders follow, but not in
  // the trash: what was deleted inside a folder would not be counted.
  const [folderSizes, setFolderSizes] = useState<ReadonlyMap<string, KnownSize>>(() => new Map());
  const knownSizes = useRef(folderSizes);
  const listed = view && !view.query.trash ? view : null;
  useEffect(() => {
    if (!listed) return;
    let active = true;
    const { entries, round } = listed;
    knownSizes.current = listedSizes(entries, knownSizes.current);
    void readSizes(sizesToRead(entries, knownSizes.current, round), {
      ask: (folders) => invoke<SizesAnswer>('catalog_folder_sizes', { request: { source: { account, vault }, folders } }),
      active: () => active,
      busy: (reason) => toUserError(reason).code === 'busy_retry',
      wait: () => new Promise((resolve) => { window.setTimeout(resolve, 2000); }),
      found: (read, sizes) => {
        knownSizes.current = withSizes(knownSizes.current, read, sizes, round);
        setFolderSizes(knownSizes.current);
      },
    });
    return () => { active = false; };
  }, [listed, account, vault]);

  function load(next: CatalogQuery) {
    setShowTransfers(false);
    select(null);
    setLoading(true);
    setLoadingMore(false);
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
    const onPath = treePath.some((folder) => folder.id === id);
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
    setLoadingMore(false);
    setRequest({ ...request, cursor: null, sort, descending: request.sort === sort ? !request.descending : false });
  }

  const nextCursor = view && view.query.generation === generation && sameCatalogList(request, view.query)
    ? view.next
    : null;

  /** The next page, appended: the selection and the rows above stay. */
  function more() {
    if (nextCursor === null || loadingMore) return;
    setLoadingMore(true);
    setRequest({ ...request, cursor: nextCursor });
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

  // New files still uploading show as rows of their own until confirmed.
  const shown = loading || error ? [] : request.trash ? view.entries
    : withUploads(view.entries, view.uploading, view.path.at(-1)!.id);
  const expanded = new Set([...treePath.map(({ id }) => id), ...opened].filter((id) => !collapsed.has(id)));

  // A file still uploading is shown, never acted on.
  const selectedEntry = shown.find((entry) => entry.id === selectedId && !isUploading(entry));
  // Only entries on this page count: a selection never acts on rows unseen.
  const selectedEntries = shown.filter((entry) => selection.ids.has(entry.id) && !isUploading(entry));
  const hover = live?.hover;
  const dropTarget = hover && dropFolder ? folderAt(hover.x, hover.y) ?? dropFolder : null;
  // The Transfers page shows the commands of the folder, never the trash ones.
  const editor = !canEdit || !live ? undefined : request.trash && !showTransfers
    ? <TrashBar live={live} selected={selectedEntry} many={selectedEntries} empty={!loading && !error && shown.length === 0} actions={trashActions} quiet={syncing} listed={showTransfers} />
    : <EditBar live={live} folder={view.path.at(-1)!} selected={selectedEntry} many={selectedEntries} rename={setRenaming} actions={editActions} quiet={syncing} listed={showTransfers} fromSaved={savedOn ? () => setSavedOpen(true) : undefined}
      fromChats={chatsOn ? () => setChatsOpen(true) : undefined} />;

  /** The right-click menu: the same commands as the bar above the list. */
  function menuItems(kind: MenuKind): MenuItem[] {
    if (!live || !canEdit) return [];
    const busy = !!blocking(live);
    const targets = selectedEntries.length ? selectedEntries : selectedEntry ? [selectedEntry] : [];
    const single = targets.length === 1 ? targets[0] : undefined;
    const files = targets.filter((entry) => entry.kind === 'file');
    const purging = trashActions.current?.purging ?? false;
    if (request.trash) {
      if (kind === 'empty') return [
        ...(purging ? [{ label: t('trash.empty'), danger: true, disabled: busy || shown.length === 0, run: () => trashActions.current?.empty() }] : []),
        { label: t('explorer.refresh'), separator: purging, run: first },
      ];
      return [
        { label: t('trash.restore'), disabled: busy || !targets.length, run: () => void live.send({ command: 'restore', nodes: targets.map((entry) => entry.id) }) },
        ...(purging ? [{ label: t('trash.purge'), danger: true, disabled: busy || !targets.length, run: () => trashActions.current?.purge(targets) }] : []),
      ];
    }
    if (kind === 'empty') return [
      { label: t('commands.newFolder'), disabled: busy || !folderView, run: () => editActions.current?.newFolder() },
      { label: t('commands.uploadFiles'), disabled: busy || !folderView, run: () => editActions.current?.upload(false) },
      { label: t('commands.uploadFolder'), disabled: busy || !folderView, run: () => editActions.current?.upload(true) },
      ...(savedOn ? [{ label: t('commands.fromSaved'), disabled: busy || !folderView, run: () => setSavedOpen(true) }] : []),
      ...(chatsOn ? [{ label: t('chats.title'), disabled: busy || !folderView, run: () => setChatsOpen(true) }] : []),
      { label: t('commands.paste'), keys: 'Ctrl+V', separator: true, disabled: busy || !folderView, run: pasteClipboard },
      { label: t('explorer.refresh'), separator: true, run: first },
    ];
    return [
      { label: t('commands.open'), disabled: !single || (single.kind === 'file' && busy),
        run: () => { if (single?.kind === 'folder') navigate(single.id); else if (single) void live.send(openCommand(single.id)); } },
      { label: t('commands.download'), disabled: busy || !files.length, run: () => void startDownloads(live, files.map(downloadItem)) },
      { label: t('versions.title'), disabled: single?.kind !== 'file', run: () => single && setVersionsOf({ id: single.id, name: single.name }) },
      { label: t('commands.rename'), keys: 'F2', separator: true, disabled: busy || !single, run: () => single && setRenaming(single.id) },
      { label: t('commands.delete'), keys: t('commands.deleteKey'), disabled: busy || !targets.length, run: () => void live.send({ command: 'trash', nodes: targets.map((entry) => entry.id) }) },
    ];
  }
  // STORAGE-03: this copy lost a fork. The card stays until the user
  // realigns; while it runs, it shows the rebuild bar (the session reports
  // the first phase a moment after the command starts).
  const fork = canEdit ? live?.status?.snapshot?.fork ?? null : null;
  const realigning = live?.status?.snapshot?.busy === 'realign_vault';
  const forkNotice = notice ?? (live && (fork || realigning)
    ? <ForkNotice queued={fork ?? {}} transfer={live.status?.transfer ?? null}
      rebuild={realigning ? live.status?.rebuild ?? { phase: 'channel', done: 0, total: 0 } : null}
      realign={() => void live.send({ command: 'realign_vault', vault_id: source.vault, queued: queuedTotal(fork ?? {}) })} />
    : undefined);
  const leftOutDialog = leftOutOpen && live && canEdit ? <LeftOutDialog entries={leftOutEntries} vault={offline(live) ? undefined : source.vault} close={() => setLeftOut(null)}
    apply={(operations) => { setLeftOut(null); void live.send({ command: 'apply_left_out', vault_id: source.vault, operations }); }} /> : null;
  const savedDialog = savedOpen && live && canEdit ? <SavedDialog live={live} close={() => setSavedOpen(false)} /> : null;
  const chatsDialog = chatsOpen && live && canEdit ? <ChatsDialog live={live} close={() => setChatsOpen(false)} /> : null;
  const versionsDialog = versionsOf && live && canEdit ? <VersionsDialog key={versionsOf.id} source={source} node={versionsOf.id} name={versionsOf.name}
    generation={generation} blocked={!!blocking(live)} close={() => setVersionsOf(null)}
    download={(version, label) => void (label === null
      ? startDownloads(live, [{ id: versionsOf.id, name: versionsOf.name, bytes: null }])
      : live.queueVersion?.(source.vault, versionsOf.id, version, label, downloadDir()))}
    restored={(date) => live.notify?.(t('versions.restored', { name: versionsOf.name, date }))}
    failed={(what, error) => live.notify?.(t(what === 'restore' ? 'versions.notRestored' : 'versions.notRead', { name: versionsOf.name, error: errorText(error) }), error)} /> : null;
  return <><Explorer live notice={forkNotice} path={view.path} trashView={request.trash} openTrash={openTrash}
    mode={dropNotice ?? (canEdit ? connectionLabel(live) : undefined)}
    connection={canEdit ? live?.status?.snapshot?.connection : undefined}
    activate={canEdit && live ? (id) => void live.send(openCommand(id)) : undefined}
    moveTo={canEdit && live && !request.prefix.trim() ? (nodes, parent) => void live.send({ command: 'move', nodes, parent }) : undefined}
    download={canEdit && live ? (id) => {
      const entry = shown.find((item) => item.id === id);
      if (entry) void startDownloads(live, [downloadItem(entry)]);
    } : undefined}
    versions={canEdit && live && !request.trash ? (id) => {
      const entry = shown.find((item) => item.id === id);
      if (entry && !isUploading(entry)) setVersionsOf({ id: entry.id, name: entry.name });
    } : undefined}
    playFrom={canEdit && live ? source.vault : undefined}
    dropTarget={dropTarget}
    archives={archives}
    transfers={live && canEdit ? {
      open: () => { select(null); setShowTransfers(true); },
      active: showTransfers,
      count: transferCount(live.status?.snapshot),
      view: <Transfers live={live} openLeftOut={openLeftOut} />,
    } : undefined}
    renaming={canEdit && !request.trash ? renaming : null}
    rename={(node, name) => { setRenaming(null); if (live && name) void live.send({ command: 'rename', node, name }); }}
    editor={editor} shown={shown} selectedId={selectedId} select={select} selectedIds={selection.ids} selectMany={selectMany}
    sortKey={folderView ? request.sort : undefined} descending={request.descending} sortBy={folderView ? sortBy : undefined}
    query={request.prefix} search={(prefix) => load({ ...request, prefix, cursor: null })}
    insideAt={view.insideAt} matches={view.highlights} folderSizes={request.trash ? undefined : folderSizes}
    contextMenu={live && canEdit ? menuItems : undefined}
    archiveName={archiveTitle(live)}
    navigate={navigate} toggle={toggle} readFolders={readFolders} pathChildren={pathChildren} folderGeneration={generation} expanded={expanded}
    switchArchive={switchArchive} settings={settings} syncMark={syncMark} more={nextCursor !== null && !loading && !error ? more : undefined} loadingMore={loadingMore} total={view.total}
    reload={first} loading={loading} error={error} />{leftOutDialog}{versionsDialog}{savedDialog}{chatsDialog}</>;
}

/** The key fields `pastesFiles` reads. */
function pick(event: KeyboardEvent) {
  const { key, ctrlKey, metaKey, altKey, shiftKey, repeat, defaultPrevented, isComposing } = event;
  return { key, ctrlKey, metaKey, altKey, shiftKey, repeat, defaultPrevented, isComposing };
}
