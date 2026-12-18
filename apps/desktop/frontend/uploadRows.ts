import type { CatalogFile, Entry } from './demo';

/** A new file still uploading into the open folder (from `catalog_view`). */
export type Uploading = { id: string; name: string; bytes: string | null };

/** True for a row that stands for a file not confirmed on the channel yet. */
export function isUploading(entry: Entry): boolean {
  return entry.kind === 'file' && entry.status === 'uploading';
}

/**
 * The folder's rows with its uploads among them, as rows of their own right
 * after the folders, oldest first. An upload already listed (confirmed in
 * the same read) is not shown twice.
 */
export function withUploads(entries: Entry[], uploading: readonly Uploading[], parentId: string): Entry[] {
  const listed = new Set(entries.map(({ id }) => id));
  const rows = uploading.filter(({ id }) => !listed.has(id)).map((upload): CatalogFile => ({
    id: upload.id, parentId, name: upload.name, kind: 'file', bytes: upload.bytes,
    revision: '0', versionId: null, status: 'uploading', uploadedAt: null,
  }));
  if (rows.length === 0) return entries;
  const firstFile = entries.findIndex((entry) => entry.kind !== 'folder');
  const at = firstFile < 0 ? entries.length : firstFile;
  return [...entries.slice(0, at), ...rows, ...entries.slice(at)];
}
