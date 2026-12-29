// Whether GramVault may read the user's Saved Messages: off until they turn it
// on in Settings, Account. The driver is told, and reads nothing before.

const storageKey = 'gramvault.readSaved';

/** Off unless saved otherwise. */
export const parseReadSaved = (saved: string | null) => saved === 'on';

let current: boolean | null = null;
const listeners = new Set<() => void>();

export function readSaved(): boolean {
  if (current === null) {
    try { current = parseReadSaved(window.localStorage.getItem(storageKey)); } catch { current = false; }
  }
  return current;
}

export function setReadSaved(on: boolean) {
  current = on;
  try {
    if (on) window.localStorage.setItem(storageKey, 'on');
    else window.localStorage.removeItem(storageKey);
  } catch { /* kept for this session */ }
  listeners.forEach((listener) => listener());
}

export function onReadSaved(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
