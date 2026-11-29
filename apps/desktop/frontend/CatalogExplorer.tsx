import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import type { CatalogFile, Entry, Folder } from './demo';
import { EditBar, TrashBar } from './EditBar';
import { Explorer, folderAt } from './Explorer';
import { downloadCommand, editable, type Live } from './live';

export type Source = { account: string; vault: string };

type Query = { folder: string | null; prefix: string; cursor: string | null; trash: boolean };

type WireFile = Omit<CatalogFile, 'status'> & { availability: CatalogFile['status'] | null };
type WireView = { path: Folder[]; entries: (Folder | WireFile)[]; next: string | null };
type View = { path: Folder[]; entries: Entry[]; next: string | null };

export function CatalogExplorer({ source, switchArchive, settings, live }: { source: Source; switchArchive?: () => void; settings?: () => void; live?: Live }) {
  const [request, setRequest] = useState<Query>({ folder: null, prefix: '', cursor: null, trash: false });
  const [view, setView] = useState<View | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [selectedId, select] = useState<string | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  // Renames queued but not yet confirmed: shown at once, like Explorer,
  // until the catalog has the new name or the queue reports a failure.
  const [renamed, setRenamed] = useState<ReadonlyMap<string, string>>(() => new Map());
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set());
  const generation = live?.catalogGeneration;
  const loaded = useRef(generation);
  const [dropNotice, setDropNotice] = useState<string | null>(null);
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
        setDropNotice('Per caricare file serve il vault aperto con Telegram connesso.');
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
      void invoke<WireView>('catalog_view', { request: { ...request, prefix: prefix || null, source } }).then((result) => {
        if (!active) return;
        const entries = result.entries.map((entry): Entry => entry.kind === 'folder' ? entry : { ...entry, status: entry.availability ?? 'unknown' });
        setView({ ...result, entries });
        setRenamed((previous) => {
          const confirmed = [...previous].filter(([id, name]) => entries.some((entry) => entry.id === id && entry.name === name));
          if (!confirmed.length) return previous;
          const next = new Map(previous);
          for (const [id] of confirmed) next.delete(id);
          return next;
        });
        setLoading(false);
      }, (reason: unknown) => {
        if (!active) return;
        setError(typeof reason === 'string' ? reason : 'Impossibile leggere il catalogo locale.');
        setLoading(false);
      });
    }, prefix && !request.cursor ? 250 : 0);
    return () => { active = false; window.clearTimeout(timer); };
  }, [request, source]);

  // A failed rename shows the confirmed name again; a lost answer gives up after a minute.
  const latest = live?.results[0];
  useEffect(() => {
    if (!latest || latest.ok && latest.command !== 'queue_failed') return;
    if (latest.command === 'queue_failed' || latest.command === 'rename' || latest.command === 'background_drain') setRenamed(new Map());
  }, [latest]);
  useEffect(() => {
    if (!renamed.size) return;
    const timer = window.setTimeout(() => setRenamed(new Map()), 60_000);
    return () => window.clearTimeout(timer);
  }, [renamed]);

  function load(next: Query) {
    select(null);
    setLoading(true);
    setError(null);
    setRequest(next);
  }

  function navigate(id: string) {
    setCollapsed(new Set());
    load({ folder: id, prefix: '', cursor: null, trash: false });
  }

  function toggle(id: string) {
    setCollapsed((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function first() { load({ ...request, cursor: null }); }

  function openTrash() {
    setCollapsed(new Set());
    load({ folder: null, prefix: '', cursor: null, trash: true });
  }

  if (!view) return <main className="catalog-launcher"><section className="catalog-card">
    <h1>Archivio locale</h1>
    {error ? <p role="alert">{error}</p> : <p role="status">Apertura del catalogo in sola lettura…</p>}
    <div className="actions">
      {error && <button className="action" onClick={first}>Ricarica</button>}
      {switchArchive && <button className="action" onClick={switchArchive}>Cambia archivio</button>}
      {settings && <button className="action" onClick={settings}>Impostazioni</button>}
    </div>
  </section></main>;

  const shown = loading || error ? [] : view.entries.map((entry) => renamed.has(entry.id) ? { ...entry, name: renamed.get(entry.id)! } : entry);
  const expanded = new Set(view.path.filter((folder) => !collapsed.has(folder.id)).map((folder) => folder.id));
  const branches = new Map<string, Folder[]>();
  for (const folder of view.path.slice(1)) {
    if (folder.parentId !== null) branches.set(folder.parentId, [folder]);
  }
  // Trashed folders cannot be opened, so they never become tree branches.
  if (!request.prefix.trim() && !request.trash) {
    branches.set(view.path.at(-1)!.id, shown.filter((entry) => entry.kind === 'folder'));
  }

  const canEdit = editable(live, source.vault);
  const selectedEntry = shown.find((entry) => entry.id === selectedId);
  target.current = { folder: request.trash || request.prefix.trim() ? null : view.path.at(-1)!.id, editable: canEdit };
  const hover = live?.hover;
  const dropTarget = hover && canEdit && target.current.folder ? folderAt(hover.x, hover.y) ?? target.current.folder : null;
  const editor = !canEdit || !live ? undefined : request.trash
    ? <TrashBar live={live} selected={selectedEntry} />
    : <EditBar live={live} folder={view.path.at(-1)!} selected={selectedEntry} rename={setRenaming} />;
  return <Explorer live path={view.path} trashView={request.trash} openTrash={openTrash}
    mode={dropNotice ?? (request.trash ? 'Cestino' : canEdit ? 'Connesso · modifiche sul canale' : undefined)}
    activate={canEdit && live ? (id) => void live.send({ command: 'open_file', node: id }) : undefined}
    moveTo={canEdit && live && !request.prefix.trim() ? (node, parent) => void live.send({ command: 'move', node, parent }) : undefined}
    download={canEdit && live ? (id) => void live.send(downloadCommand(id)) : undefined}
    dropTarget={dropTarget}
    renaming={canEdit && !request.trash ? renaming : null}
    pending={renamed}
    rename={(node, name) => {
      setRenaming(null);
      if (!live || !name) return;
      setRenamed((previous) => new Map(previous).set(node, name));
      void live.send({ command: 'rename', node, name }).then((queued) => {
        if (!queued) setRenamed((previous) => { const next = new Map(previous); next.delete(node); return next; });
      });
    }}
    editor={editor} shown={shown} selectedId={selectedId} select={select}
    query={request.prefix} search={(prefix) => load({ ...request, prefix, cursor: null })}
    navigate={navigate} toggle={toggle} folders={(id) => branches.get(id) ?? []} expanded={expanded}
    switchArchive={switchArchive} settings={settings} next={view.next && !loading && !error ? () => load({ ...request, cursor: view.next }) : undefined}
    first={request.cursor && !loading && !error ? first : undefined} reload={first} loading={loading} error={error} />;
}
