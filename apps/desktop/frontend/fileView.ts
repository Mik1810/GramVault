/** How the files are shown: the list, or a grid with small or large icons (#121). */
export const FILE_VIEWS = ['list', 'small', 'large'] as const;
export type FileView = typeof FILE_VIEWS[number];

const storageKey = 'gramvault.file-view';

export function parseFileView(saved: string | null): FileView {
  return FILE_VIEWS.find((view) => view === saved) ?? 'list';
}

export function storedFileView(): FileView {
  try { return parseFileView(window.localStorage.getItem(storageKey)); } catch { return 'list'; }
}

export function saveFileView(view: FileView) {
  try { window.localStorage.setItem(storageKey, view); } catch { /* kept for this session */ }
}

/** Space around the grid's cells inside the file pane: top and bottom, left and right. */
export const GRID_EDGE = { y: 8, x: 4 };

/**
 * The grid's cells in a pane this wide: as many columns as fit, sharing the
 * width. The cell has room for the icon and two lines of name; bigger text
 * makes it wider and taller.
 */
export function gridCells(view: 'small' | 'large', paneWidth: number, textSize: number) {
  const { art, least } = view === 'small' ? { art: 52, least: 104 } : { art: 100, least: 152 };
  const room = Math.max(0, paneWidth - 2 * GRID_EDGE.x);
  const columns = Math.max(1, Math.floor(room / Math.max(least, textSize * 8)));
  const nameHeight = 2 * Math.ceil(textSize * 1.4);
  return { art, columns, columnWidth: room / columns || 1, nameHeight, lineHeight: 4 + 8 + art + 6 + nameHeight + 8 };
}
