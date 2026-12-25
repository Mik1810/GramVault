// What differs between Windows and Linux in the window (#60). The WebView
// tells which system it runs on: WebView2 on Windows, WebKitGTK on Linux.

import { invoke } from '@tauri-apps/api/core';
import type { Package } from './media';

export const isWindows = navigator.userAgent.includes('Windows');

let asked: Promise<Package> | undefined;
/** How GramVault was installed; it does not change while it runs. */
export function packagedAs(): Promise<Package> {
  return asked ??= invoke<Package>('packaged_as').catch(() => 'system');
}

/** A full path on this system: `C:\…` or `\\server\…` on Windows, `/…` on Linux. */
export function absolutePath(path: string): boolean {
  return isWindows ? /^([a-zA-Z]:\\|\\\\)/.test(path) : path.startsWith('/');
}

/** An example of a download folder, for hints and placeholders. */
export const examplePath = isWindows ? 'D:\\Downloads' : '/home/user/Downloads';
