/**
 * Search results come in two groups: names that start with the text, then
 * names that contain it further on. These helpers place the divider row
 * between the groups and split a name around its highlighted part.
 */

/**
 * The entry that starts the second group in the loaded list, after a page.
 * `previous` is the list the page is added to, or null for a first page;
 * `insideFrom` is the page's own start of the second group.
 */
export function insideStart(previous: { count: number; at: number | null } | null, insideFrom: number | null | undefined): number | null {
  if (previous?.at != null) return previous.at;
  if (insideFrom == null) return null;
  return (previous?.count ?? 0) + insideFrom;
}

/**
 * The rows of a list of `count` entries with a divider row before entry `at`.
 * Rows count the divider; entries do not.
 */
export function rowLayout(count: number, at: number | null | undefined) {
  const divider = at != null && at >= 0 && at < count ? at : null;
  return {
    divider,
    rows: count + (divider === null ? 0 : 1),
    /** The row of an entry. */
    rowOf: (entry: number) => (divider !== null && entry >= divider ? entry + 1 : entry),
    /** The first entry at or after a row. */
    entryAt: (row: number) => (divider !== null && row > divider ? row - 1 : row),
  };
}

/** A name split around its highlight, given as UTF-16 offsets; null without a valid one. */
export function highlightParts(name: string, range: readonly [number, number] | null | undefined): [string, string, string] | null {
  if (!range) return null;
  const [start, end] = range;
  if (!(Number.isInteger(start) && Number.isInteger(end) && start >= 0 && start < end && end <= name.length)) return null;
  return [name.slice(0, start), name.slice(start, end), name.slice(end)];
}
