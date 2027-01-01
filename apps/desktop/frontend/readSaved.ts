// Whether GramVault may read the user's Saved Messages: off until they turn it
// on in Settings, Account. The driver is told, and reads nothing before.

const storageKey = 'gramvault.readSaved';

/** Off unless saved otherwise. */
export const parseReadSaved = (saved: string | null) => saved === 'on';

/**
 * Whether it may read the chats the user chooses (#144): another switch, off
 * too until they turn it on.
 */
const chatsKey = 'gramvault.readChats';

let current: boolean | null = null;
let chats: boolean | null = null;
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
  // One depends on the other, and does not come back by itself.
  if (!on && autoSaved()) keepAuto(null);
  listeners.forEach((listener) => listener());
}

export function readChats(): boolean {
  if (chats === null) {
    try { chats = parseReadSaved(window.localStorage.getItem(chatsKey)); } catch { chats = false; }
  }
  return chats;
}

export function setReadChats(on: boolean) {
  chats = on;
  try {
    if (on) window.localStorage.setItem(chatsKey, 'on');
    else window.localStorage.removeItem(chatsKey);
  } catch { /* kept for this session */ }
  listeners.forEach((listener) => listener());
}

export function onReadSaved(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/**
 * The archive the new files go into by themselves, off at first: one only, or
 * they would be in more than one. `since` tells this time it was turned on
 * from the others: only what comes after it is imported.
 */
export type AutoSaved = { vault: string; since: number; name: string | null };

const autoKey = 'gramvault.autoSaved';

export function parseAutoSaved(saved: string | null): AutoSaved | null {
  try {
    const { vault, since, name } = JSON.parse(saved ?? 'null') as Partial<AutoSaved>;
    return typeof vault === 'string' && vault !== '' && Number.isSafeInteger(since) && since! >= 0
      ? { vault, since: since!, name: typeof name === 'string' ? name : null } : null;
  } catch { return null; }
}

let auto: AutoSaved | null | undefined;

export function autoSaved(): AutoSaved | null {
  if (auto === undefined) {
    try { auto = parseAutoSaved(window.localStorage.getItem(autoKey)); } catch { auto = null; }
  }
  return auto;
}

function keepAuto(next: AutoSaved | null) {
  auto = next;
  try {
    if (next) window.localStorage.setItem(autoKey, JSON.stringify(next));
    else window.localStorage.removeItem(autoKey);
  } catch { /* kept for this session */ }
}

/** Needs the reading on. */
export function setAutoSaved(next: AutoSaved | null) {
  keepAuto(readSaved() ? next : null);
  listeners.forEach((listener) => listener());
}

/** Tells the driver both settings. */
export function readSavedCommand(on: boolean, to: AutoSaved | null) {
  return { command: 'read_saved', on, ...(on && to ? { auto: { vault_id: to.vault, since: to.since } } : {}) };
}
