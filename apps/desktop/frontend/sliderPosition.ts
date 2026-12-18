/** Width of the slider thumb in styles.css: its centre runs from half of it to the other end. */
export const THUMB = 24;

/** The position for a pointer `x` pixels from the left of a track `width` wide, from 0 to `last`. */
export function thumbPosition(x: number, width: number, last: number): number {
  const run = width - THUMB;
  if (run <= 0) return 0;
  return Math.min(last, Math.max(0, ((x - THUMB / 2) / run) * last));
}
