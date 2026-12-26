import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useSyncExternalStore } from 'react';
import type { Entry } from './demo';
import { jpegUrl, onPreviews, pictureKind, PictureShelf, previews, type Picture, type PreviewSetting } from './previews';

const shelf = new PictureShelf();
/** Files that only pass by while scrolling are not asked for. */
const SETTLE = 150;
/** After a refusal, such as no connection, before asking again. */
const PAUSE = 5000;
/** As many as the core takes at once. */
const AT_ONCE = 100;

// One question at a time for the whole window: another drops the pictures of
// the one before. The grid is drawn again at each change.
let asking = false;
let changes = 0;
const grids = new Set<() => void>();
const changed = () => { changes++; grids.forEach((draw) => draw()); };
const onChange = (draw: () => void) => { grids.add(draw); return () => { grids.delete(draw); }; };

async function ask(vaultId: string, wanted: readonly string[], nodes: ReadonlyMap<string, string>) {
  const listed = await invoke<{ version: string; small: string | null }[]>('open_pictures', {
    vaultId, files: wanted.map((version) => ({ node: nodes.get(version), version })),
  });
  const found = new Map(listed.map(({ version, small }) => [version, small]));
  for (const version of wanted) {
    const small = found.get(version);
    shelf.put(version, small === undefined ? { none: true } : { small: small ? `data:image/jpeg;base64,${small}` : undefined });
  }
  changed();
  await Promise.all([...found.keys()].map(async (version) => {
    const bytes = new Uint8Array(await invoke<ArrayBuffer>('take_picture', { version }).catch(() => new ArrayBuffer(0)));
    if (bytes.length) shelf.put(version, { src: jpegUrl(bytes) });
    else window.setTimeout(changed, shelf.failed(version, Date.now()));
    changed();
  }));
}

/** The version whose picture `entry` can have on Telegram. */
function pictured(entry: Entry): string | null {
  if (entry.kind !== 'file' || !('versionId' in entry) || !entry.versionId || !pictureKind(entry.name)) return null;
  return entry.status === 'available' || entry.status === 'unknown' ? entry.versionId : null;
}

/**
 * The small pictures (#121) of the entries drawn in the grid, asked from
 * Telegram once they stay in sight. `vault` is the open archive; without it
 * only those already here are shown.
 */
export function usePictures(entries: readonly Entry[], vault: string | undefined): { setting: PreviewSetting; pictureOf: (entry: Entry) => Picture | undefined } {
  const setting = useSyncExternalStore(onPreviews, previews);
  const change = useSyncExternalStore(onChange, () => changes);
  const nodes = new Map<string, string>();
  if (setting.on) for (const entry of entries) { const version = pictured(entry); if (version) nodes.set(version, entry.id); }
  const wanted = shelf.missing([...nodes.keys()], Date.now()).slice(0, AT_ONCE);
  const latest = useRef({ wanted, nodes });
  latest.current = { wanted, nodes };
  const key = wanted.join();
  useEffect(() => {
    if (!vault || !key) return;
    const timer = window.setTimeout(() => {
      // The end of the one before draws again, and comes back here.
      if (asking) return;
      asking = true;
      const again = () => { asking = false; changed(); };
      void ask(vault, latest.current.wanted, latest.current.nodes).then(again, () => window.setTimeout(again, PAUSE));
    }, SETTLE);
    return () => window.clearTimeout(timer);
  }, [vault, key, change]);
  return {
    setting,
    pictureOf: (entry) => {
      const version = setting.on ? pictured(entry) : null;
      return version ? shelf.get(version) : undefined;
    },
  };
}
