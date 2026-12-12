/**
 * UI-06: the width of the explorer's sidebar, dragged from its right edge
 * and kept on this PC. Arrows move it by one step; a double click brings
 * back the default.
 */
export const SIDEBAR_WIDTH = { min: 180, max: 480, normal: 220, step: 16 } as const;

const storageKey = 'gramvault.sidebar-width';

/** A width within the limits, in whole pixels; anything unreadable is the default. */
export function clampSidebarWidth(value: number): number {
  if (!Number.isFinite(value)) return SIDEBAR_WIDTH.normal;
  return Math.min(SIDEBAR_WIDTH.max, Math.max(SIDEBAR_WIDTH.min, Math.round(value)));
}

/** The width saved as text, or the default. */
export function parseSidebarWidth(saved: string | null): number {
  if (saved === null || !/^\d{2,4}$/.test(saved)) return SIDEBAR_WIDTH.normal;
  return clampSidebarWidth(Number(saved));
}

/** The width after a key: arrows by one step, Home and End to the limits; null for other keys. */
export function keyedSidebarWidth(width: number, key: string): number | null {
  switch (key) {
    case 'ArrowLeft': return clampSidebarWidth(width - SIDEBAR_WIDTH.step);
    case 'ArrowRight': return clampSidebarWidth(width + SIDEBAR_WIDTH.step);
    case 'Home': return SIDEBAR_WIDTH.min;
    case 'End': return SIDEBAR_WIDTH.max;
    default: return null;
  }
}

export function storedSidebarWidth(): number {
  try {
    return parseSidebarWidth(window.localStorage.getItem(storageKey));
  } catch {
    return SIDEBAR_WIDTH.normal;
  }
}

export function saveSidebarWidth(width: number) {
  try { window.localStorage.setItem(storageKey, String(clampSidebarWidth(width))); } catch { /* kept for this session */ }
}
