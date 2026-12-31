/**
 * Where each entry of the file view is: one per line in the list, several in
 * the grid (#121). Positions are in the view's content, in pixels below the
 * column header, scrolling included, so entries not drawn yet (only those in
 * view are) are counted from the fixed height of their line. Search results
 * have a divider before their second group: it takes room of its own and
 * the second group starts on a new line.
 */
export type FileLayout = ReturnType<typeof fileLayout>;
export type Box = { left: number; right: number; top: number; bottom: number };

/** The height an overlay scrollbar takes at the bottom, with the pointer on it. */
export const BAR_ROOM = 24;

/**
 * The room to leave under the last entry: a horizontal scrollbar drawn over
 * the list (Linux) would take the clicks meant for that entry. A bar with a
 * place of its own (Windows) already makes the list shorter.
 */
export function roomUnderBar({ scrollWidth, clientWidth, offsetHeight, clientHeight }: {
  scrollWidth: number; clientWidth: number; offsetHeight: number; clientHeight: number;
}): number {
  return scrollWidth > clientWidth && offsetHeight - clientHeight < 2 ? BAR_ROOM : 0;
}

export function fileLayout({ count, at, columns = 1, columnWidth = Infinity, lineHeight, dividerHeight = lineHeight }: {
  count: number;
  /** The entry that starts the second group, if there is one. */
  at?: number | null;
  columns?: number;
  /** In a list any point of the line belongs to its entry. */
  columnWidth?: number;
  lineHeight: number;
  dividerHeight?: number;
}) {
  const divider = at != null && at >= 0 && at < count ? at : null;
  const split = divider ?? 0;
  /** Lines before the divider. */
  const before = Math.ceil(split / columns);
  const lines = before + Math.ceil((count - split) / columns);
  const gap = divider === null ? 0 : dividerHeight;
  const dividerTop = before * lineHeight;
  const lineOf = (entry: number) => (entry < split ? Math.floor(entry / columns) : before + Math.floor((entry - split) / columns));
  const columnOf = (entry: number) => (entry < split ? entry : entry - split) % columns;
  /** The first entry of a line; past the last line, the number of entries. */
  const firstOf = (line: number) => (line < before ? line * columns : Math.min(count, split + (line - before) * columns));
  /** The entry after a line's last one. */
  const endOf = (line: number) => (line < before ? Math.min(split, (line + 1) * columns) : firstOf(line + 1));
  /** The line at a height; on the divider, the one after it. */
  const lineAt = (y: number) => (y < dividerTop ? Math.floor(y / lineHeight) : before + Math.max(0, Math.floor((y - dividerTop - gap) / lineHeight)));
  const topOf = (entry: number) => lineOf(entry) * lineHeight + (entry >= split ? gap : 0);

  return {
    count, columns, lineHeight, divider, dividerTop, topOf,
    height: lines * lineHeight + gap,
    /** Entries [start, end) to draw for a view this tall at `top`, with `margin` more lines on both sides. */
    drawn(top: number, height: number, margin: number): [number, number] {
      const first = Math.max(0, lineAt(top) - margin);
      const last = Math.min(lines, lineAt(top + height) + 1 + margin);
      return first < last ? [firstOf(first), firstOf(last)] : [count, count];
    },
    /** The first entry of the line at `top`. */
    firstAt: (top: number) => Math.max(0, Math.min(count - 1, firstOf(Math.max(0, lineAt(top))))),
    /** How far to scroll to see an entry; its group's first line keeps the divider in view. */
    scrollTopOf: (entry: number) => (divider !== null && lineOf(entry) === before ? dividerTop : topOf(entry)),
    /** The entry one line up or down, in the same column or at the end of a shorter line. */
    vertical(entry: number, step: 1 | -1): number {
      const line = lineOf(entry) + step;
      if (line < 0 || line >= lines) return entry;
      return Math.min(endOf(line) - 1, firstOf(line) + columnOf(entry));
    },
    /** The entries a rectangle touches, in order. */
    touched({ left, right, top, bottom }: Box): number[] {
      if (count <= 0 || lineHeight <= 0 || bottom < 0) return [];
      const from = Math.max(0, Math.floor(left / columnWidth));
      const to = Math.min(columns - 1, Math.floor(right / columnWidth));
      const found: number[] = [];
      for (let line = Math.max(0, lineAt(top)); line < lines; line += 1) {
        const start = firstOf(line);
        if (topOf(start) > bottom) break;
        for (let entry = start + from; entry <= start + to && entry < endOf(line); entry += 1) found.push(entry);
      }
      return found;
    },
  };
}
