// Synced folders (#96): what the desktop process answers, and the pure parts
// of the Settings section.

export type SyncFolder = {
  id: string;
  source: string;
  /** The names of the archive folder; null when it is no longer there. */
  target: string[] | null;
  finished_at: string | null;
  uploaded: number;
  skipped: number;
};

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
  bytes: number;
  skipped: number;
  uploaded: number;
  files: number;
  folders: number;
  stopped: boolean;
  error: { code: string; params?: Record<string, string>; detail?: string } | null;
};

export type SyncRow = { path: string; kind: string; size: number | null };

export const idle: SyncStatus = {
  folder: null, preview: 0, phase: 'idle', seen: 0, new: 0, modified: 0, unchanged: 0, queued: 0,
  ignored: 0, bytes: 0, skipped: 0, uploaded: 0, files: 0, folders: 0, stopped: false, error: null,
};

/** While the desktop process works, the window asks how it is doing. */
export function working(phase: SyncPhase): boolean {
  return phase === 'scanning' || phase === 'applying';
}

/** Whether a preview has something to upload or create. */
export function hasChanges(status: SyncStatus): boolean {
  return status.files > 0 || status.folders > 0;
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
