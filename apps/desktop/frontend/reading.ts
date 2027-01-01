/** Uploads whose files are still being read, or being taken back (#139). */

export type ReadingImport = {
  id: string;
  /** The first of what was dropped, and how many more there are. */
  name: string; more: number;
  /** Files found so far, or still to take out of the queue. */
  files: number;
  cancelling: boolean;
};

/** What to say of one: the text, with its count. */
export function readingStep({ files, cancelling }: ReadingImport): 'searching' | 'found' | 'removing' | 'ending' {
  if (cancelling) return files > 0 ? 'removing' : 'ending';
  return files > 0 ? 'found' : 'searching';
}

/** How an upload that was cancelled ended; null when it was not cancelled. */
export function cancelledImport(result: unknown): { end: 'later' | 'files' | 'folders' | 'nothing'; files: number } | null {
  const report = (result ?? {}) as { cancelled?: boolean; interrupted?: boolean; files?: number; folders?: number };
  if (!report.cancelled) return null;
  const files = report.files ?? 0;
  return { end: report.interrupted ? 'later' : files > 0 ? 'files' : (report.folders ?? 0) > 0 ? 'folders' : 'nothing', files };
}
