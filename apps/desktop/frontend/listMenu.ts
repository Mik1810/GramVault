/** One entry of the right-click menu; a separator draws a line before it. */
export type MenuItem = {
  label: string;
  run: () => void;
  disabled?: boolean;
  danger?: boolean;
  separator?: boolean;
  /** A shortcut shown on the right, as in File Explorer's menu. */
  keys?: string;
};

/** Where the menu was asked for: on entries, or on the empty list. */
export type MenuKind = 'entries' | 'empty';

/** Keeps the space between the menu and the window's edges. */
const MARGIN = 4;

/**
 * The menu's top-left corner: at the pointer, moved left or up when it
 * would leave the window, and never above or left of its edge.
 */
export function placeMenu(x: number, y: number, width: number, height: number, viewWidth: number, viewHeight: number) {
  const left = x + width + MARGIN > viewWidth ? x - width : x;
  const top = y + height + MARGIN > viewHeight ? y - height : y;
  return {
    left: Math.max(MARGIN, Math.min(left, viewWidth - width - MARGIN)),
    top: Math.max(MARGIN, Math.min(top, viewHeight - height - MARGIN)),
  };
}

/**
 * The selection a right click acts on, as in File Explorer: a selected
 * entry keeps the whole selection, any other entry becomes the only one.
 * Null when the selection stays as it is.
 */
export function selectionForMenu(selected: ReadonlySet<string>, clicked: string): string[] | null {
  return selected.has(clicked) ? null : [clicked];
}

/**
 * The item the arrows move to from `from` (-1: none yet), skipping the
 * disabled ones and wrapping around; -1 when none can be chosen.
 */
export function nextItem(items: readonly Pick<MenuItem, 'disabled'>[], from: number, step: 1 | -1): number {
  for (let moved = 1; moved <= items.length; moved += 1) {
    const index = (((from + step * moved) % items.length) + items.length) % items.length;
    if (!items[index].disabled) return index;
  }
  return -1;
}
