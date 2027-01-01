/**
 * Files of the Saved Messages, or of a chat, as the window lists them: the name each gets in
 * the archive, and how the import of the chosen ones is going.
 */

import type { FileGroup } from './fileGroups';

export type SavedKind = 'document' | 'photo' | 'video' | 'animation' | 'audio' | 'voice' | 'video_note';
export type SavedFile = {
  message: number;
  /** Seconds since 1970. */
  date: number;
  kind: SavedKind;
  size: number;
  name: string | null;
  extension: string;
  title: string | null;
  performer: string | null;
  caption: string | null;
  /** Seconds a film lasts. */
  duration?: number | null;
  /** The archive already has it. */
  imported: boolean;
};
export type SavedItem = {
  /** None for the Saved Messages: each chat numbers its messages on its own. */
  chat?: number | null;
  message: number; name: string; size: number;
  state: 'waiting' | 'downloading' | 'uploading' | 'imported' | 'failed';
  reason: string | null; received: number | null;
};
export type SavedStatus = { vault_id: string; active: boolean; paused: boolean; items: SavedItem[] };
/** What a name made up for a file starts with, in the user's language. */
export type NameWords = { document: string; photo: string; video: string; audio: string; voice: string };
export type SavedName = { stem: string; extension: string };

/**
 * What the folder these files go into is called at the top of the archive, in
 * each language: its name is all that tells it, so every PC knows it.
 */
export const OWN_FOLDERS = ['Messaggi salvati', 'Saved Messages'];

/** Those names, from the one to make it with. */
export function ownFolders(name: string): string[] {
  return [name, ...OWN_FOLDERS.filter((other) => other !== name)];
}

/** Whether `folder` is that folder; `top` is the top of the archive. */
export function isOwnFolder(folder: { name: string; parentId: string | null }, top: string | undefined): boolean {
  return top !== undefined && folder.parentId === top && OWN_FOLDERS.some((name) => name.toLowerCase() === folder.name.toLowerCase());
}

/** What the backend takes in one command. */
export const MAX_AT_ONCE = 1000;
const MAX_BYTES = 255;
const FROM_CAPTION = 80;

const bytes = (text: string) => new TextEncoder().encode(text).length;

/** What no file name can have becomes `_`, as in a download. */
function clean(text: string): string {
  // eslint-disable-next-line no-control-regex
  return text.replace(/[<>:"/\\|?*\u0000-\u001f\u007f]/g, '_').trim();
}

/** Shortens `stem` until the whole name fits, never in the middle of a character. */
function fit(stem: string, extension: string): string {
  const letters = [...stem];
  while (letters.length > 1 && bytes(letters.join('') + extension) > MAX_BYTES) letters.pop();
  return letters.join('').trimEnd();
}

/** The folder the files of a chat go into; `other` when its name has nothing to give. */
export function chatFolder(title: string, other: string): string {
  return fit(clean(title).replace(/[. ]+$/, ''), '').replace(/[. ]+$/, '') || other;
}

/** The date and time of the PC, in the order that sorts. */
export function stamp(date: number): string {
  const at = new Date(date * 1000);
  const two = (value: number) => String(value).padStart(2, '0');
  return `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())} ${two(at.getHours())}.${two(at.getMinutes())}.${two(at.getSeconds())}`;
}

function split(name: string): SavedName {
  const dot = name.lastIndexOf('.');
  return dot > 0 && /^\.[^\s.]{1,12}$/.test(name.slice(dot))
    ? { stem: name.slice(0, dot), extension: name.slice(dot) } : { stem: name, extension: '' };
}

/** The name it was sent with, or one that says what it is and when it was sent. */
export function suggestedName(file: SavedFile, words: NameWords): SavedName {
  const sent = file.name ? split(clean(file.name)) : null;
  if (sent?.stem) return { stem: fit(sent.stem, sent.extension), extension: sent.extension };
  const extension = file.extension ? `.${file.extension}` : '';
  if (file.kind === 'audio' && file.title) {
    return { stem: fit(clean(file.performer ? `${file.performer} - ${file.title}` : file.title), extension), extension };
  }
  const word = file.kind === 'animation' || file.kind === 'video_note' ? words.video : words[file.kind];
  return { stem: `${word} ${stamp(file.date)}`, extension };
}

/** The first line of the caption as a name; null when it has nothing to give. */
export function captionStem(file: SavedFile, extension: string): string | null {
  const line = clean((file.caption ?? '').trim().split('\n')[0]);
  return /[\p{L}\p{N}]/u.test(line) ? fit([...line].slice(0, FROM_CAPTION).join('').replace(/[. ]+$/, ''), extension) : null;
}

/** Whether the archive and Windows take it as a name. */
export function validName({ stem, extension }: SavedName): boolean {
  const name = stem.trim() + extension;
  return stem.trim() !== '' && clean(name) === name && !/[. ]$/.test(name) && bytes(name) <= MAX_BYTES;
}

/** The files that came by themselves with their names, as the import takes them. */
export function named(files: readonly SavedFile[], words: NameWords): { message: number; name: string; size: number }[] {
  return files.map((file) => {
    const sent = suggestedName(file, words);
    // Nobody is there to correct it.
    const { stem, extension } = validName(sent) ? sent : suggestedName({ ...file, name: null, title: null }, words);
    return { message: file.message, name: stem + extension, size: file.size };
  });
}

/** `1:42`, or `1:02:03` for a long film. */
export function filmLength(seconds: number): string {
  const two = (value: number) => String(value).padStart(2, '0');
  const [hours, minutes] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60];
  return `${hours ? `${hours}:${two(minutes)}` : minutes}:${two(Math.floor(seconds) % 60)}`;
}

export type SavedMonth = FileGroup<SavedFile> & { date: Date };

/** The files by month of the PC's calendar, in their order. */
export function byMonth(files: readonly SavedFile[]): SavedMonth[] {
  const months = new Map<string, SavedMonth>();
  for (const file of files) {
    const date = new Date(file.date * 1000);
    const key = `${date.getFullYear()}-${date.getMonth()}`;
    const month = months.get(key);
    if (month) month.files.push(file); else months.set(key, { key, date, files: [file] });
  }
  return [...months.values()];
}

/** Adds a page to the list, each message once. */
export function withPage(files: readonly SavedFile[], page: readonly SavedFile[]): SavedFile[] {
  const known = new Set(files.map((file) => file.message));
  return [...files, ...page.filter((file) => !known.has(file.message))];
}

/** The files that can be ticked: not on their way, nor in the archive. */
export function choosable(files: readonly SavedFile[], items: ReadonlyMap<number, SavedItem>): SavedFile[] {
  return files.filter((file) => {
    const state = items.get(file.message)?.state;
    return state === 'failed' || (state === undefined && !file.imported);
  });
}

/** Commands that take all of the chosen files, from the newest. */
export function batches<T extends { message: number }>(chosen: readonly T[]): T[][] {
  const sorted = [...chosen].sort((a, b) => b.message - a.message);
  return Array.from({ length: Math.ceil(sorted.length / MAX_AT_ONCE) }, (_, at) => sorted.slice(at * MAX_AT_ONCE, (at + 1) * MAX_AT_ONCE));
}
