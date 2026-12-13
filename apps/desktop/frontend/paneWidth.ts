/**
 * The widths of the explorer's side panes, dragged from their inner edge and
 * kept on this PC: the sidebar from its right edge (UI-06), the Details pane
 * from its left edge (#102). Arrows move the edge by one step; Home and End
 * go to the limits; a double click brings back the normal width.
 */
export type Pane = {
  readonly min: number;
  readonly max: number;
  readonly normal: number;
  readonly step: number;
  /** The edge that is dragged: dragging it outwards widens the pane. */
  readonly edge: 'right' | 'left';
  readonly storageKey: string;
};

export const SIDEBAR: Pane = { min: 180, max: 480, normal: 220, step: 16, edge: 'right', storageKey: 'gramvault.sidebar-width' };
export const DETAILS: Pane = { min: 220, max: 480, normal: 260, step: 16, edge: 'left', storageKey: 'gramvault.details-width' };

/** A width within the limits, in whole pixels; anything unreadable is the default. */
export function clampWidth(pane: Pane, value: number): number {
  if (!Number.isFinite(value)) return pane.normal;
  return Math.min(pane.max, Math.max(pane.min, Math.round(value)));
}

/** The width saved as text, or the default. */
export function parseWidth(pane: Pane, saved: string | null): number {
  if (saved === null || !/^\d{2,4}$/.test(saved)) return pane.normal;
  return clampWidth(pane, Number(saved));
}

/**
 * The width after the pointer moved by `dx` pixels from where the drag
 * started: to the right widens the sidebar and narrows the Details pane.
 */
export function draggedWidth(pane: Pane, from: number, dx: number): number {
  return clampWidth(pane, pane.edge === 'right' ? from + dx : from - dx);
}

/**
 * The width after a key: the arrow pointing outwards widens by one step, the
 * other narrows; Home and End to the limits; null for other keys.
 */
export function keyedWidth(pane: Pane, width: number, key: string): number | null {
  const outwards = pane.edge === 'right' ? 'ArrowRight' : 'ArrowLeft';
  const inwards = pane.edge === 'right' ? 'ArrowLeft' : 'ArrowRight';
  switch (key) {
    case outwards: return clampWidth(pane, width + pane.step);
    case inwards: return clampWidth(pane, width - pane.step);
    case 'Home': return pane.min;
    case 'End': return pane.max;
    default: return null;
  }
}

export function storedWidth(pane: Pane): number {
  try {
    return parseWidth(pane, window.localStorage.getItem(pane.storageKey));
  } catch {
    return pane.normal;
  }
}

export function saveWidth(pane: Pane, width: number) {
  try { window.localStorage.setItem(pane.storageKey, String(clampWidth(pane, width))); } catch { /* kept for this session */ }
}
