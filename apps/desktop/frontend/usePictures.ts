import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useSyncExternalStore } from 'react';
import type { Entry } from './demo';
import type { LeftOutEntry } from './leftOut';
import { jpegUrl, onPreviews, pictureKind, PictureShelf, previews, type Picture, type PreviewSetting } from './previews';

/** Files that only pass by while scrolling are not asked for. */
const SETTLE = 150;
/** After a refusal, such as no connection, before asking again. */
const PAUSE = 5000;
/** As many as the core takes at once. */
const AT_ONCE = 100;

type Source<C> = {
  /** Which of `keys` have a picture, and its blurred copy. */
  open: (keys: readonly string[], context: C) => Promise<{ version: string | number; small: string | null }[]>;
  take: (key: string) => Promise<ArrayBuffer>;
  /** How many at once, when fewer than the core takes. */
  atOnce?: number;
  /** Nothing means there is none, not that it did not arrive. */
  sure?: boolean;
};

/**
 * A hook that has the pictures of the `keys` drawn asked from `source` once
 * they stay in sight; without a `context` only those already here are given.
 */
function pictureSource<C>(source: Source<C>) {
  const shelf = new PictureShelf();
  // One question at a time for the whole window: another drops the pictures of
  // the one before. What shows them is drawn again at each change.
  let asking = false;
  let changes = 0;
  const views = new Set<() => void>();
  const changed = () => { changes++; views.forEach((draw) => draw()); };
  const onChange = (draw: () => void) => { views.add(draw); return () => { views.delete(draw); }; };

  async function ask(wanted: readonly string[], context: C) {
    const listed = await source.open(wanted, context);
    const found = new Map(listed.map(({ version, small }) => [String(version), small]));
    for (const key of wanted) {
      const small = found.get(key);
      shelf.put(key, small === undefined ? { none: true } : { small: small ? `data:image/jpeg;base64,${small}` : undefined });
    }
    changed();
    await Promise.all([...found.keys()].map(async (key) => {
      const bytes = new Uint8Array(await source.take(key).catch(() => new ArrayBuffer(0)));
      if (bytes.length) shelf.put(key, { src: jpegUrl(bytes) });
      else if (source.sure) shelf.put(key, { none: true });
      else window.setTimeout(changed, shelf.failed(key, Date.now()));
      changed();
    }));
  }

  return function useKeys(keys: readonly string[], context: C | undefined): (key: string) => Picture | undefined {
    const change = useSyncExternalStore(onChange, () => changes);
    const wanted = shelf.missing(keys, Date.now()).slice(0, source.atOnce ?? AT_ONCE);
    const latest = useRef({ wanted, context });
    latest.current = { wanted, context };
    const ready = context !== undefined;
    const key = wanted.join();
    useEffect(() => {
      if (!ready || !key) return;
      const timer = window.setTimeout(() => {
        // The end of the one before draws again, and comes back here.
        if (asking || latest.current.context === undefined) return;
        asking = true;
        const again = () => { asking = false; changed(); };
        void ask(latest.current.wanted, latest.current.context).then(again, () => window.setTimeout(again, PAUSE));
      }, SETTLE);
      return () => window.clearTimeout(timer);
    }, [ready, key, change]);
    return (one) => shelf.get(one);
  };
}

const useVersions = pictureSource<{ vaultId: string; nodes: ReadonlyMap<string, string> }>({
  open: (versions, { vaultId, nodes }) => invoke('open_pictures', { vaultId, files: versions.map((version) => ({ node: nodes.get(version), version })) }),
  take: (version) => invoke('take_picture', { version }),
});

/** By chat and message, as each chat numbers its own; no chat is the Saved Messages. */
const useMessages = pictureSource<{ chat: number | null }>({
  open: async (keys, { chat }) => {
    const found = await invoke<{ version: number; small: string | null }[]>('open_saved_pictures', { chat, messages: keys.map(messageOf) });
    return found.map(({ version, small }) => ({ version: messageKey(chat, version), small }));
  },
  take: (key) => invoke('take_saved_picture', { message: messageOf(key) }),
});
const messageKey = (chat: number | null, message: number) => `${chat ?? ''}:${message}`;
const messageOf = (key: string) => Number(key.slice(key.indexOf(':') + 1));

/** The photos of the chats; their blurred copies come with the list. */
const useChats = pictureSource<true>({
  open: async (chats) => {
    await invoke('open_chat_photos', { chats: chats.map(Number) });
    return chats.map((version) => ({ version, small: null }));
  },
  take: (chat) => invoke('take_chat_photo', { chat: Number(chat) }),
});

/** Made from the files of this PC: few at a time, as each takes a moment and
 * those scrolled past are not waited for. */
const useLocal = pictureSource<true>({
  open: async (keys) => keys.map((version) => ({ version, small: null })),
  take: (key) => { const at = key.indexOf(':'); return invoke('sync_picture', { preview: Number(key.slice(0, at)), path: key.slice(at + 1) }); },
  atOnce: 8,
  sure: true,
});

/** The same, for the files of the changes a realignment left out. */
const useLeftOut = pictureSource<true>({
  open: async (keys) => keys.map((version) => ({ version, small: null })),
  take: (operation) => invoke('left_out_picture', { operation }),
  atOnce: 8,
  sure: true,
});

/** The version whose picture `entry` can have on Telegram. */
export function pictured(entry: Entry): string | null {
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
  const nodes = new Map<string, string>();
  if (setting.on) for (const entry of entries) { const version = pictured(entry); if (version) nodes.set(version, entry.id); }
  const get = useVersions([...nodes.keys()], vault ? { vaultId: vault, nodes } : undefined);
  return {
    setting,
    pictureOf: (entry) => {
      const version = setting.on ? pictured(entry) : null;
      return version ? get(version) : undefined;
    },
  };
}

/** Those of the files drawn of a chat, or of the Saved Messages, by message, if `online`. */
export function useSavedPictures(chat: number | null, messages: readonly number[], online: boolean): (message: number) => Picture | undefined {
  const { on } = useSyncExternalStore(onPreviews, previews);
  const get = useMessages(on ? messages.map((message) => messageKey(chat, message)) : [], online ? { chat } : undefined);
  return (message) => (on ? get(messageKey(chat, message)) : undefined);
}

/** The photos of `chats`, which have one, by chat. */
export function useChatPhotos(chats: readonly number[], online: boolean): (chat: number) => Picture | undefined {
  const get = useChats(chats.map(String), online ? true : undefined);
  return (chat) => get(String(chat));
}

/** Those of the changes drawn: from the file on this PC, or from Telegram. */
export function useLeftOutPictures(entries: readonly LeftOutEntry[], vault: string | undefined): (entry: LeftOutEntry) => Picture | undefined {
  const { on } = useSyncExternalStore(onPreviews, previews);
  const nodes = new Map<string, string>();
  if (on) for (const { picture } of entries) if (picture) nodes.set(picture.version, picture.node);
  const local = useLeftOut(on ? entries.filter((entry) => entry.local).map((entry) => entry.operation) : [], true);
  const sent = useVersions([...nodes.keys()], vault ? { vaultId: vault, nodes } : undefined);
  return (entry) => (!on ? undefined : entry.local ? local(entry.operation) : entry.picture ? sent(entry.picture.version) : undefined);
}

/** Those of the files drawn of the preview of a sync, by path. */
export function useSyncPictures(paths: readonly string[], preview: number): (path: string) => Picture | undefined {
  const { on } = useSyncExternalStore(onPreviews, previews);
  // Another check may find another content at the same path.
  const get = useLocal(on ? paths.map((path) => `${preview}:${path}`) : [], true);
  return (path) => (on ? get(`${preview}:${path}`) : undefined);
}
