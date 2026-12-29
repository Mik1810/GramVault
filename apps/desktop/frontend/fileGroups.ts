/**
 * Files in groups, as the window that imports them and the one that shows what
 * a sync changes list them: where each group is, and which files are drawn.
 * There may be thousands, and only those in sight are.
 */

export type FileGroup<T> = { key: string; files: T[] };

/** A heading for each group, then lines all as tall. */
export type GroupShape = { heading: number; line: number; columns: number };
export type GroupBlock = {
  top: number; height: number;
  /** The files drawn, and the space of the lines above them. */
  first: number; last: number; before: number;
  /** Close enough to be drawn at all. */
  near: boolean;
};

/** Lines drawn above and below those in sight. */
const MARGIN = 4;
/** The sizes of a tile, as in `.files-grid`. */
const TILE = { least: 150, gap: 12, edge: 40 };
/** Over the first tiles, so that the mark around a chosen one is not cut. */
export const GRID_TOP = 6;

/** The heights of rows and tiles with this text size, in a list this wide. */
export function groupShape(grid: boolean, width: number, text: number): GroupShape {
  const line = Math.ceil(text * 1.4);
  const heading = line + 20;
  if (!grid) return { heading, line: Math.max(48, 2 * line + 10), columns: 1 };
  const room = Math.max(TILE.least, width - TILE.edge);
  const columns = Math.max(1, Math.floor((room + TILE.gap) / (TILE.least + TILE.gap)));
  const tile = (room - (columns - 1) * TILE.gap) / columns;
  return { heading: heading + GRID_TOP, line: Math.round(tile * 0.75) + 2 * line + 20, columns };
}

export function groupBlocks(groups: readonly FileGroup<unknown>[], { heading, line, columns }: GroupShape, scrolled: number, height: number): GroupBlock[] {
  let top = 0;
  return groups.map(({ files }) => {
    const lines = Math.ceil(files.length / columns);
    const start = top + heading;
    const within = (value: number) => Math.min(lines, Math.max(0, value));
    const from = within(Math.floor((scrolled - start) / line) - MARGIN);
    const to = within(Math.ceil((scrolled + height - start) / line) + MARGIN);
    const block = { top, height: heading + lines * line, first: from * columns, last: Math.min(files.length, to * columns), before: from * line, near: false };
    top += block.height;
    block.near = top > scrolled - MARGIN * line && block.top < scrolled + height + MARGIN * line;
    return block;
  });
}

/** How far to scroll to have a file in sight; null when it is not there. */
export function groupTop<T>(groups: readonly FileGroup<T>[], { heading, line, columns }: GroupShape, is: (file: T) => boolean): number | null {
  let top = 0;
  for (const { files } of groups) {
    const at = files.findIndex(is);
    if (at >= 0) return top + Math.floor(at / columns) * line;
    top += heading + Math.ceil(files.length / columns) * line;
  }
  return null;
}
