/**
 * The result of Export (export_vault) as the backend reports it, reduced to
 * what the notice says: whether every file was written and still matches its
 * fingerprint, and otherwise which ones do not (#122).
 */

export type ExportResult = {
  complete: boolean;
  /** Files checked on disk after the export. */
  files: number;
  /** Files missing, not downloaded or different from the archive's. */
  unsound: number;
  /** Folders missing; a missing folder is named only when no file is. */
  folders: number;
  /** The paths of the first files, or folders, inside the export folder. */
  names: string[];
};

/** How many names fit in the notice. */
const SHOWN = 3;

const number = (value: unknown) => (typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0);

/** The export result in a shape the notice can rely on; an export is complete only when the backend says so. */
export function readExport(result: unknown): ExportResult {
  const raw = (result ?? {}) as Record<string, unknown>;
  const unsound = number(raw.unsound);
  const folders = number(raw.folders);
  const list = unsound ? raw.unsound_names : raw.folder_names;
  const names = Array.isArray(list) ? list.filter((name): name is string => typeof name === 'string') : [];
  return { complete: raw.complete === true && !unsound && !folders, files: number(raw.files), unsound, folders, names: names.slice(0, SHOWN) };
}
