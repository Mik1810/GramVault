import type { Folder } from './demo';

export type FolderPage = { entries: Folder[]; next: string | null };
export type ReadFolderPage = (parent: string, cursor: string | null) => Promise<FolderPage>;
export type LoadedFolders = FolderPage & { pages: number };

/**
 * Whether a branch reload happens out of sight: the same archive already
 * shows this branch and only the catalog generation moved (an edit
 * confirmed, here or on another PC). Its folders stay on screen until the
 * new ones arrive, without a loading row that would push the sidebar down
 * at every confirmation. A first load, another archive or more pages of the
 * same generation show the loading row.
 */
export function quietReload<R>(shown: { read: R; generation: number } | null, read: R, generation: number): boolean {
  return !!shown && shown.read === read && shown.generation !== generation;
}

/** Rebuild a branch from its first page, or continue its own cursor. */
export async function readSidebarPages(
  read: ReadFolderPage,
  parent: string,
  wanted: number,
  signal: AbortSignal,
  previous?: LoadedFolders,
): Promise<LoadedFolders> {
  const entries = previous ? [...previous.entries] : [];
  let pages = previous?.pages ?? 0;
  let next = previous?.next ?? null;
  while (pages < wanted && (pages === 0 || next !== null)) {
    signal.throwIfAborted();
    const page = await read(parent, next);
    signal.throwIfAborted();
    entries.push(...page.entries);
    next = page.next;
    pages += 1;
  }
  return { entries, next, pages };
}
