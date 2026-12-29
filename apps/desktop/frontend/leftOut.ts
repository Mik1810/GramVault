/**
 * STORAGE-03, phase 3: the changes of this PC that a realignment left out,
 * as the session lists them, and the rules of the window that makes them
 * again. Files go under the folder they were uploaded into; ticking a file
 * ticks its folder, unticking a folder unticks what is inside. A later change of
 * a node made here follows its creation the same way, without the indent.
 */
export type LeftOutKind = 'folder' | 'upload' | 'version' | 'restore_version' | 'rename' | 'move' | 'trash' | 'restore' | 'other';
export type LeftOutEntry = {
  operation: string;
  kind: LeftOutKind;
  name: string | null;
  /** The new name of a rename, the folder of a move ('' is the archive). */
  to: string | null;
  /** The left-out folder this change goes into, if any. */
  folder: string | null;
  /** The left-out creation this change follows (a later change of a node made here, or a move into a folder made here). */
  requires?: string | null;
  /** `changed`: the other PC changed it too, offered unticked. */
  state: 'ready' | 'changed' | 'blocked';
  reason: string | null;
  left_at: string;
  /** What it is about is a folder. */
  directory?: boolean;
  /** Its file is on this PC, and a small picture can be made from it. */
  local?: boolean;
  /** The file in the archive whose picture Telegram may have. */
  picture?: { node: string; version: string } | null;
};
export type LeftOutRow = { entry: LeftOutEntry; blocked: string | null };
/** A folder to make again with what goes into it, the other changes, or those that cannot be made. */
export type LeftOutGroup = { key: string; kind: 'folder' | 'others' | 'blocked'; folder: LeftOutEntry | null; path: string[]; files: LeftOutRow[] };

/**
 * The rows in tree order: each folder followed by what goes into it. A change
 * whose folder cannot be made again cannot be made either.
 */
export function leftOutRows(entries: readonly LeftOutEntry[]): LeftOutRow[] {
  const byId = new Map(entries.map((entry) => [entry.operation, entry]));
  const children = new Map<string, LeftOutEntry[]>();
  for (const entry of entries) {
    if (entry.folder && byId.has(entry.folder)) children.set(entry.folder, [...(children.get(entry.folder) ?? []), entry]);
  }
  const rows: LeftOutRow[] = [];
  const visit = (entry: LeftOutEntry) => {
    rows.push({ entry, blocked: null });
    children.get(entry.operation)?.forEach(visit);
  };
  for (const entry of entries) if (!entry.folder || !byId.has(entry.folder)) visit(entry);
  // Blocked: its own reason, or the first one up its folders and the creations it follows.
  for (const row of rows) {
    for (const id of [row.entry.operation, ...above(byId, row.entry.operation)]) {
      const entry = byId.get(id)!;
      if (entry.state === 'blocked') { row.blocked = entry.reason ?? 'failed'; break; }
    }
  }
  return rows;
}

/** The rows as the window shows them, those that cannot be made again last. */
export function leftOutGroups(rows: readonly LeftOutRow[]): LeftOutGroup[] {
  const free = rows.filter((row) => !row.blocked);
  const folders = new Map(free.filter(({ entry }) => entry.kind === 'folder').map(({ entry }) => [entry.operation, entry]));
  const pathOf = (folder: LeftOutEntry): string[] => {
    const path: string[] = [];
    const seen = new Set<string>();
    for (let at: LeftOutEntry | undefined = folder; at && !seen.has(at.operation); at = at.folder ? folders.get(at.folder) : undefined) {
      seen.add(at.operation);
      path.unshift(at.name ?? '');
    }
    return path;
  };
  const rest = free.filter(({ entry }) => entry.kind !== 'folder');
  const inside = (folder: string) => rest.filter(({ entry }) => entry.folder === folder);
  const groups: LeftOutGroup[] = [...folders.values()].map((folder) => ({ key: folder.operation, kind: 'folder', folder, path: pathOf(folder), files: inside(folder.operation) }));
  const others = rest.filter(({ entry }) => !entry.folder || !folders.has(entry.folder));
  const blocked = rows.filter((row) => row.blocked);
  if (others.length) groups.push({ key: 'others', kind: 'others', folder: null, path: [], files: others });
  if (blocked.length) groups.push({ key: 'blocked', kind: 'blocked', folder: null, path: [], files: blocked });
  return groups;
}

/** Ticks or unticks several changes, each as `toggle` does. */
export function toggleAll(rows: readonly LeftOutRow[], selected: ReadonlySet<string>, operations: readonly string[], on: boolean): Set<string> {
  return operations.reduce((next, operation) => toggle(rows, next, operation, on), new Set(selected));
}

/** What a change needs first: its folders and the creations it follows, transitively. */
function above(byId: ReadonlyMap<string, LeftOutEntry>, operation: string): string[] {
  const found: string[] = [];
  const queue = [operation];
  while (queue.length) {
    const entry = byId.get(queue.shift()!);
    for (const next of [entry?.folder, entry?.requires]) {
      if (next && byId.has(next) && !found.includes(next) && next !== operation) { found.push(next); queue.push(next); }
    }
  }
  return found;
}

/** The changes ticked when the window opens: all but those the other PC changed too. */
export function initialSelection(rows: readonly LeftOutRow[]): Set<string> {
  return new Set(rows.filter((row) => !row.blocked && row.entry.state === 'ready').map((row) => row.entry.operation));
}

/** The changes that can be ticked. */
export function selectable(rows: readonly LeftOutRow[]): string[] {
  return rows.filter((row) => !row.blocked).map((row) => row.entry.operation);
}

/** Ticks or unticks one change, with its folders or with what it holds. */
export function toggle(rows: readonly LeftOutRow[], selected: ReadonlySet<string>, operation: string, on: boolean): Set<string> {
  const next = new Set(selected);
  const row = rows.find((candidate) => candidate.entry.operation === operation);
  if (!row || row.blocked) return next;
  const byId = new Map(rows.map((candidate) => [candidate.entry.operation, candidate.entry]));
  if (on) {
    for (const id of [operation, ...above(byId, operation)]) next.add(id);
  } else {
    next.delete(operation);
    for (const other of rows) if (above(byId, other.entry.operation).includes(operation)) next.delete(other.entry.operation);
  }
  return next;
}

/** «Select all» is ticked only when everything that can be ticked is. */
export function allSelected(rows: readonly LeftOutRow[], selected: ReadonlySet<string>): boolean {
  const ids = selectable(rows);
  return ids.length > 0 && ids.every((id) => selected.has(id));
}

/** The chosen changes, in the list's order (folders before their files). */
export function chosen(rows: readonly LeftOutRow[], selected: ReadonlySet<string>): string[] {
  return rows.filter((row) => !row.blocked && selected.has(row.entry.operation)).map((row) => row.entry.operation);
}
