// The archives as folders in File Explorer (#52), Windows only. The choice
// is kept in the window's storage: once on, it is turned on again at every
// launch as soon as the account is signed in.
import { invoke } from '@tauri-apps/api/core';
import { isWindows } from './platform';

const KEY = 'gramvault.explorer';

export const explorerAvailable = isWindows;

export function explorerWanted(): boolean {
  try { return window.localStorage.getItem(KEY) === 'on'; } catch { return false; }
}

function remember(on: boolean) {
  try {
    if (on) window.localStorage.setItem(KEY, 'on');
    else window.localStorage.removeItem(KEY);
  } catch { /* the choice lasts until the window closes */ }
}

export async function explorerOn(): Promise<boolean> {
  return explorerAvailable ? invoke<boolean>('explorer_status') : false;
}

/** Turns the folders on or off; resolves to the state reached. */
export async function setExplorer(on: boolean): Promise<boolean> {
  const state = await invoke<boolean>('explorer_set', { enabled: on });
  remember(on);
  return state;
}

/** The GramVault entry in File Explorer's navigation pane. */
export interface PaneState {
  /** The package is beside the app (installed from the MSI). */
  available: boolean;
  installed: boolean;
  /** Shown in this run: the package's identity applies from the next launch. */
  active: boolean;
  /** The administrator request was declined: nothing changed. */
  cancelled: boolean;
}

export async function paneState(): Promise<PaneState> {
  return invoke<PaneState>('explorer_pane_status');
}

/** Trusts GramVault's certificate and installs the package, or removes both. */
export async function setPane(on: boolean): Promise<PaneState> {
  return invoke<PaneState>('explorer_pane_set', { enabled: on });
}

/** At launch, once signed in: back on if it was on. Errors stay silent here. */
export async function restoreExplorer(): Promise<void> {
  if (!explorerAvailable || !explorerWanted()) return;
  if (await explorerOn().catch(() => false)) return;
  await invoke('explorer_set', { enabled: true }).catch(() => undefined);
}
