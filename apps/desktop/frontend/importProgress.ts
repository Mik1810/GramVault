/** The import from the Saved Messages as one row, and in the sidebar's count. */

export type SavedImport = {
  paused: boolean; done: number; total: number;
  /** Bytes gone through, half by the download and half by the upload. */
  moved: number; bytes: number;
  /** Its uploads among the pending operations. */
  queued: number;
  /** The file, when it is only one. */
  name: string | null;
};

/** How far it is; by files when none of them says its size. */
export function importPercent({ done, total, moved, bytes }: SavedImport): number {
  const part = bytes > 0 ? moved / bytes : total > 0 ? done / total : 0;
  return Math.min(100, Math.floor(part * 100));
}

type Counts = { pending_operations?: number | null; interrupted_jobs?: number | null; pending_downloads?: number | null; saved?: SavedImport | null };

/** Transfers still to end: a file being imported counts once, also while its upload is queued. */
export function transferCount(snapshot: Counts | null | undefined): number {
  const saved = snapshot?.saved;
  return queuedElsewhere(snapshot) + (snapshot?.interrupted_jobs ?? 0) + (snapshot?.pending_downloads ?? 0) + (saved ? saved.total - saved.done : 0);
}

/** The edits in the queue that are not of the import, which has its own row. */
export function queuedElsewhere(snapshot: Pick<Counts, 'pending_operations' | 'saved'> | null | undefined): number {
  return Math.max(0, (snapshot?.pending_operations ?? 0) - (snapshot?.saved?.queued ?? 0));
}
