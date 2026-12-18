/**
 * Selection by dragging a rectangle over the file list, as in File
 * Explorer. Positions are in the list's content: pixels from the top of the
 * table, scrolling included, so rows not drawn yet (the list draws only
 * those in view) are counted from their fixed height.
 */

/** A drag shorter than this is a click. */
export const BAND_START = 4;

/**
 * The rows the band from `fromY` to `toY` touches, below a header of
 * `headerHeight`: [first, last], or null when it touches none.
 */
export function bandRows(fromY: number, toY: number, headerHeight: number, rowHeight: number, rowCount: number): [number, number] | null {
  if (rowHeight <= 0 || rowCount <= 0) return null;
  const top = Math.min(fromY, toY) - headerHeight;
  const bottom = Math.max(fromY, toY) - headerHeight;
  if (bottom < 0) return null;
  const first = Math.max(0, Math.floor(top / rowHeight));
  const last = Math.min(rowCount - 1, Math.floor(bottom / rowHeight));
  return first <= last ? [first, last] : null;
}

/**
 * The entries on rows `first` to `last`, as indexes into the list: the
 * search divider, which is a row but not an entry, is skipped.
 */
export function bandEntries([first, last]: [number, number], entryAt: (row: number) => number, count: number): [number, number] | null {
  const from = entryAt(first);
  const to = Math.min(count, entryAt(last + 1)) - 1;
  return from <= to ? [from, to] : null;
}

/** The selection while dragging: the rows touched, added to `base` (Ctrl held). */
export function bandSelection(touched: readonly string[], base: ReadonlySet<string> | null): string[] {
  return base ? [...new Set([...base, ...touched])] : [...touched];
}

/**
 * How far the list scrolls on one tick while the pointer is past its top
 * or bottom edge: faster the further out, zero inside.
 */
export function edgeScroll(pointerY: number, top: number, bottom: number, zone = 24, fastest = 24): number {
  if (pointerY < top + zone) return -Math.min(fastest, Math.ceil((top + zone - pointerY) / 3));
  if (pointerY > bottom - zone) return Math.min(fastest, Math.ceil((pointerY - (bottom - zone)) / 3));
  return 0;
}
