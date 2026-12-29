// Synced folders (#96): what the desktop process answers, and the pure parts
// of the Settings section.

import type { FileGroup } from './fileGroups';

export type SyncFolder = {
  id: string;
  source: string;
  /** The names of the archive folder; null when it is no longer there. */
  target: string[] | null;
  finished_at: string | null;
  uploaded: number;
  skipped: number;
  automatic: boolean;
  /** Set when the automatic sync waits for the user to look. */
  paused: { modified: number; total: number } | null;
  /** Why the last automatic sync did not happen: an error code. */
  error: string | null;
  /** Files whose upload failed, tried again once they change: the first
   * ones, and how many in all. */
  failed: string[];
  failed_count: number;
  /** What the user leaves out of it. */
  exclude: Exclusions;
};

export type Exclusions = { folders: string[]; extensions: string[] };

export type SyncPhase = 'idle' | 'scanning' | 'ready' | 'applying' | 'done' | 'failed';

export type SyncStatus = {
  folder: string | null;
  preview: number;
  phase: SyncPhase;
  seen: number;
  new: number;
  modified: number;
  unchanged: number;
  queued: number;
  ignored: number;
  excluded: number;
  /** Left as they are after an earlier version was restored. */
  held: number;
  bytes: number;
  skipped: number;
  uploaded: number;
  files: number;
  folders: number;
  stopped: boolean;
  renamed: number;
  moved: number;
  /** Started by itself: no preview of it is shown. */
  automatic: boolean;
  uploaded_bytes: number;
  current: string | null;
  /** Bytes of the uploads on their way. */
  pending_bytes: number;
  /** Automatic folders waiting for the user. */
  waiting: number;
  /** Grows each time a check or an upload ends. */
  results: number;
  error: { code: string; params?: Record<string, string>; detail?: string } | null;
};

export type SyncRow = { path: string; kind: string; size: number | null };

/** The files of one folder below the synced one; its own have no path. */
export type SyncGroup = FileGroup<SyncRow>;

/** The files under their folder, in the order the folders are first met. */
export function byFolder(rows: readonly SyncRow[]): SyncGroup[] {
  const folders = new Map<string, SyncGroup>();
  for (const row of rows) {
    const key = row.path.slice(0, Math.max(0, row.path.lastIndexOf('/')));
    const folder = folders.get(key);
    if (folder) folder.files.push(row); else folders.set(key, { key, files: [row] });
  }
  return [...folders.values()];
}

/** What happens to a file, among those the window has a word for. */
export function change(kind: string): 'new' | 'modified' | 'trashed' | 'renamed' | 'moved' {
  return kind === 'modified' || kind === 'trashed' || kind === 'renamed' || kind === 'moved' ? kind : 'new';
}

export const idle: SyncStatus = {
  folder: null, preview: 0, phase: 'idle', seen: 0, new: 0, modified: 0, unchanged: 0, queued: 0,
  ignored: 0, excluded: 0, held: 0, bytes: 0, skipped: 0, uploaded: 0, files: 0, folders: 0, stopped: false, renamed: 0, moved: 0,
  automatic: false, uploaded_bytes: 0, current: null, pending_bytes: 0, waiting: 0, results: 0, error: null,
};

/** Bytes sent so far: the files confirmed and what is moving now, never more
 * than the sync has and never less than before (a file sent and not yet
 * confirmed leaves both counts for a moment). */
export function sentBytes(status: SyncStatus, transfer: { direction: string; done: number; total: number } | null, before: number): number {
  // The window is not told whose bytes are moving: they count only while they
  // can all be this sync's.
  const moving = transfer?.direction === 'upload' && transfer.total <= status.pending_bytes ? transfer.done : 0;
  return Math.min(status.bytes, Math.max(before, status.uploaded_bytes + moving));
}

/** By bytes; by files when nothing is uploaded, as with renames only. */
export function percent(status: SyncStatus, sent: number): number {
  return Math.floor(100 * (status.bytes > 0 ? sent / status.bytes : status.uploaded / Math.max(1, status.files)));
}

export type Sample = { at: number; done: number };

/** The samples of the last `window` milliseconds, with the new one. */
export function sampled(samples: Sample[], at: number, done: number, window = 15_000): Sample[] {
  return [...samples.filter((sample) => at - sample.at <= window && sample.done <= done), { at, done }];
}

/** Bytes a second over the samples; 0 until they span a few seconds. */
export function speed(samples: Sample[]): number {
  const first = samples[0], last = samples[samples.length - 1];
  if (!first || last.at - first.at < 3000) return 0;
  return (last.done - first.done) * 1000 / (last.at - first.at);
}

/** What the window marks on the Settings button. */
export function mark(status: SyncStatus): 'paused' | 'running' | null {
  if (status.waiting > 0) return 'paused';
  return status.automatic && working(status.phase) ? 'running' : null;
}

/** While the desktop process works, the window asks how it is doing. */
export function working(phase: SyncPhase): boolean {
  return phase === 'scanning' || phase === 'applying';
}

/** Whether a preview has something to upload or create. */
export function hasChanges(status: SyncStatus): boolean {
  return status.files > 0 || status.folders > 0;
}

/** An excluded folder or extension as the user reads it. */
export const shownFolder = (path: string) => path.replaceAll('/', '\\');
export const shownExtension = (extension: string) => `.${extension}`;

/** Everything left out, on one line; empty when nothing is. */
export function exclusionSummary({ folders, extensions }: Exclusions): string {
  return [folders.map(shownFolder), extensions.map(shownExtension)]
    .filter((list) => list.length > 0).map((list) => list.join(', ')).join(' - ');
}

/** The last part of a path of this PC, as the default archive folder name. */
export function folderName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** Why a file was left out: the codes the desktop process uses. */
export const REASONS = [
  'link', 'online_only', 'too_large', 'invalid_name', 'unreadable', 'name_clash', 'kind_clash', 'busy',
  'changed', 'queued', 'changed_on_pc', 'no_space', 'in_use', 'parent_failed', 'failed',
] as const;
export type Reason = (typeof REASONS)[number];

export function reason(code: string): Reason {
  return (REASONS as readonly string[]).includes(code) ? code as Reason : 'failed';
}

/** The rows of a long list to draw: those in view and a few around them. */
export function visibleRows(scrollTop: number, height: number, rowHeight: number, count: number, overscan = 4): [number, number] {
  const first = Math.max(0, Math.min(count, Math.floor(scrollTop / rowHeight) - overscan));
  const last = Math.min(count, first + Math.ceil(height / rowHeight) + overscan * 2);
  return [first, last];
}

/** Whether the next block of rows is needed: the end is near and there is more. */
export function needsRows(scrollTop: number, height: number, rowHeight: number, loaded: number, total: number): boolean {
  return loaded < total && scrollTop + height > (loaded - 10) * rowHeight;
}
