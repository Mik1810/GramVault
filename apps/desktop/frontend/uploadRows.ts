import type { CatalogFile, Entry } from './demo';

/** A new file still uploading into the open folder (from `catalog_view`). */
export type Uploading = {
  id: string; name: string; bytes: string | null;
  /** The row it goes before, where the confirmed file will be; null: at the end. */
  before: string | null;
};

/** True for a row that stands for a file not confirmed on the channel yet. */
export function isUploading(entry: Entry): boolean {
  return entry.kind === 'file' && entry.status === 'uploading';
}

/**
 * The folder's rows with its uploads among them, each where the confirmed
 * row will be (the catalog says before which row), so nothing moves when
 * Telegram confirms it. An upload already listed is not shown twice.
 */
export function withUploads(entries: Entry[], uploading: readonly Uploading[], parentId: string): Entry[] {
  const listed = new Set(entries.map(({ id }) => id));
  const waiting = uploading.filter(({ id }) => !listed.has(id));
  if (waiting.length === 0) return entries;
  const rows = [...entries];
  for (const upload of waiting) {
    const row: CatalogFile = {
      id: upload.id, parentId, name: upload.name, kind: 'file', bytes: upload.bytes,
      revision: '0', versionId: null, status: 'uploading', uploadedAt: null,
    };
    const at = upload.before === null ? -1 : rows.findIndex(({ id }) => id === upload.before);
    if (at < 0) rows.push(row);
    else rows.splice(at, 0, row);
  }
  return rows;
}
