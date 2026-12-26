/**
 * Selection by dragging a rectangle over the file view, as in File
 * Explorer. The entries it touches come from fileLayout.ts.
 */

/** A drag shorter than this is a click. */
export const BAND_START = 4;

/** The selection while dragging: the entries touched, added to `base` (Ctrl held). */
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
