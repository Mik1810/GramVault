/** A new file still uploading into the open folder (from `catalog_view`). */
export type Uploading = { id: string; name: string; bytes: string | null };

/** Rows named in the strip above the list; the rest are counted. */
export const UPLOADING_NAMED = 3;

/**
 * The uploads the strip names and how many more it only counts. The
 * oldest come first, as the session sends them.
 */
export function uploadingStrip(items: readonly Uploading[], named = UPLOADING_NAMED) {
  const shown = items.slice(0, Math.max(0, named));
  return { shown, more: items.length - shown.length };
}
