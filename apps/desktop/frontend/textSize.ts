/**
 * The size of the window's text, kept on this PC. Every size in the styles
 * is in rem, so the whole window follows the root font size, list rows
 * included (they grow with the text).
 */
export const TEXT_SIZES = [
  { id: 'small', px: 12 },
  { id: 'standard', px: 13 },
  { id: 'large', px: 15 },
  { id: 'larger', px: 17 },
] as const;

export type TextSize = typeof TEXT_SIZES[number];

const storageKey = 'gramvault.text-size';
const STANDARD = TEXT_SIZES[1];

/** The size saved under its id, or the standard one. */
export function parseTextSize(saved: string | null): TextSize {
  return TEXT_SIZES.find(({ id }) => id === saved) ?? STANDARD;
}

/** The root font size for `px`, relative to the browser's 16 px. */
export function rootFontSize(px: number): string {
  return `${px / 16 * 100}%`;
}

function stored(): TextSize {
  try {
    return parseTextSize(window.localStorage.getItem(storageKey));
  } catch {
    return STANDARD;
  }
}

let current: TextSize | null = null;

export function textSize(): TextSize {
  current ??= stored();
  return current;
}

/** Sizes the window's text; called once before the first screen. */
export function applyTextSize(value: TextSize = textSize()) {
  current = value;
  document.documentElement.style.fontSize = rootFontSize(value.px);
}

export function setTextSize(value: TextSize) {
  applyTextSize(value);
  try { window.localStorage.setItem(storageKey, value.id); } catch { /* keep it for this session */ }
}
