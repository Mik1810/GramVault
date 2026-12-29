/** What a folder holds: the current files below it, at any depth. */
export type FolderSize = { bytes: string; files: number };

/** A size with the reading of the list it was asked for. */
export type KnownSize = FolderSize & { round: object };
/** `read`: how many of the folders asked for, from the first, were read. */
export type SizesAnswer = { sizes: (FolderSize & { id: string })[]; read: number };

/** Folders asked for in one request; a slow one answers for fewer. */
export const SIZES_AT_ONCE = 50;

/**
 * The folders of the list whose size must be read. A size read for an
 * earlier reading of the list stays on screen, but is read again.
 */
export function sizesToRead(entries: readonly { id: string; kind: string }[], known: ReadonlyMap<string, KnownSize>, round: object): string[] {
  return entries.filter(({ id, kind }) => kind === 'folder' && known.get(id)?.round !== round).map(({ id }) => id);
}

/** Only the sizes of the folders listed: those of lists left behind go. */
export function listedSizes(entries: readonly { id: string }[], known: ReadonlyMap<string, KnownSize>): Map<string, KnownSize> {
  return new Map(entries.flatMap(({ id }) => {
    const size = known.get(id);
    return size ? [[id, size] as const] : [];
  }));
}

/** After an answer; a folder read but left out of it has no size. */
export function withSizes(known: ReadonlyMap<string, KnownSize>, read: readonly string[], sizes: SizesAnswer['sizes'], round: object): Map<string, KnownSize> {
  const next = new Map(known);
  for (const id of read) next.delete(id);
  for (const { id, bytes, files } of sizes) next.set(id, { bytes, files, round });
  return next;
}

/**
 * Reads the sizes a few at a time until `active` says otherwise. While the
 * archive is being rebuilt it waits and asks again: a rebuild that fails
 * does not make the list be read again.
 */
export async function readSizes(folders: readonly string[], { ask, active, busy, wait, found }: {
  ask: (folders: string[]) => Promise<SizesAnswer>;
  active: () => boolean;
  busy: (reason: unknown) => boolean;
  wait: () => Promise<void>;
  found: (read: string[], sizes: SizesAnswer['sizes']) => void;
}): Promise<void> {
  let at = 0;
  while (at < folders.length && active()) {
    const asked = folders.slice(at, at + SIZES_AT_ONCE);
    let answer: SizesAnswer;
    try {
      answer = await ask(asked);
    } catch (reason) {
      if (busy(reason)) { await wait(); continue; }
      answer = { sizes: [], read: asked.length };
    }
    if (!active()) return;
    const read = asked.slice(0, Math.max(1, answer.read));
    found(read, answer.sizes);
    at += read.length;
  }
}
