// GramVault installed from the Microsoft Store (#70). The Store updates it,
// so the new-version check (#82) stays out of sight, and its package already
// gives the entry in File Explorer's navigation pane (#52). Asked once.
import { invoke } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';

let answer: Promise<boolean> | null = null;

export function fromStore(): Promise<boolean> {
  answer ??= invoke<boolean>('store_install').catch(() => false);
  return answer;
}

/** null until known, then whether GramVault came from the Store. */
export function useFromStore(): boolean | null {
  const [store, setStore] = useState<boolean | null>(null);
  useEffect(() => { void fromStore().then(setStore); }, []);
  return store;
}
