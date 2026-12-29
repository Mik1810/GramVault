// Small pictures of photos, films and PDFs in the grid (#121): which files have
// one, the choices in Settings, and what is held while the window is open.

import type { SavedFile } from './savedFiles';

export type PictureKind = 'photo' | 'film' | 'page';

/** The same extensions as `previews.rs`, which makes the pictures. */
const KINDS: Record<PictureKind, readonly string[]> = {
  photo: ['jpg', 'jpeg', 'jfif', 'png', 'webp', 'gif', 'bmp', 'tif', 'tiff', 'heic', 'heif', 'avif'],
  film: ['mp4', 'm4v', 'mov', 'webm', 'mkv', 'ogv', 'avi', 'wmv', 'mpg', 'mpeg', 'flv', 'vob', 'm2ts', '3gp'],
  page: ['pdf'],
};

/** Null for a file that has no picture. */
export function pictureKind(name: string): PictureKind | null {
  const dot = name.lastIndexOf('.');
  if (dot < 1) return null;
  const extension = name.slice(dot + 1).toLowerCase();
  return (Object.keys(KINDS) as PictureKind[]).find((kind) => KINDS[kind].includes(extension)) ?? null;
}

/** Whether Telegram may have a small picture of this file of the Saved Messages. */
export function savedPicture(file: SavedFile): boolean {
  return file.kind === 'document' ? pictureKind(file.name ?? '') !== null : file.kind !== 'audio' && file.kind !== 'voice';
}

/** How a picture sits in its cell: filling it, cut at the edges, or whole. */
export const PICTURE_FITS = ['fill', 'whole'] as const;
export type PictureFit = typeof PICTURE_FITS[number];
export type PreviewSetting = { on: boolean; fit: PictureFit };

const storageKey = 'gramvault.previews';

/** On and filling the cell unless saved otherwise. */
export function parsePreviews(saved: string | null): PreviewSetting {
  const [on, fit] = (saved ?? '').split(' ');
  return { on: on !== 'off', fit: PICTURE_FITS.find((one) => one === fit) ?? 'fill' };
}

export const writePreviews = ({ on, fit }: PreviewSetting) => `${on ? 'on' : 'off'} ${fit}`;

let current: PreviewSetting | null = null;
const listeners = new Set<() => void>();

export function previews(): PreviewSetting {
  if (!current) {
    try { current = parsePreviews(window.localStorage.getItem(storageKey)); } catch { current = parsePreviews(null); }
  }
  return current;
}

export function setPreviews(setting: PreviewSetting) {
  current = setting;
  try { window.localStorage.setItem(storageKey, writePreviews(setting)); } catch { /* kept for this session */ }
  listeners.forEach((listener) => listener());
}

export function onPreviews(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** What is known of a version's picture; `none` when Telegram has none. */
export type Picture = { none: true } | { none?: false; small?: string; src?: string };

/** Before asking again for a picture that did not arrive: longer each time. */
const waitAfter = (tries: number) => Math.min(5000 * 2 ** (tries - 1), 300_000);

/**
 * The pictures seen since the window opened, by version, never written to
 * disk; past `limit` those not shown for longest go, never those in sight.
 * A new version of a file is another key, so an old picture never stands for
 * it.
 */
export class PictureShelf {
  private readonly held = new Map<string, Picture>();
  private readonly late = new Map<string, { tries: number; again: number }>();
  private inSight: ReadonlySet<string> = new Set();
  private readonly limit: number;

  constructor(limit = 600) {
    this.limit = limit;
  }

  get(version: string): Picture | undefined {
    return this.held.get(version);
  }

  /** The versions in sight to ask for now, in order. */
  missing(versions: readonly string[], now: number): string[] {
    this.inSight = new Set(versions);
    for (const version of versions) {
      const picture = this.held.get(version);
      if (!picture) continue;
      this.held.delete(version);
      this.held.set(version, picture);
    }
    return versions.filter((version) => {
      const picture = this.held.get(version);
      return !picture?.none && !picture?.src && now >= (this.late.get(version)?.again ?? 0);
    });
  }

  put(version: string, picture: Picture) {
    this.held.delete(version);
    this.held.set(version, picture);
    if (picture.none || picture.src) this.late.delete(version);
    for (const oldest of this.held.keys()) {
      if (this.held.size <= this.limit) break;
      if (!this.inSight.has(oldest)) this.held.delete(oldest);
    }
  }

  /** It did not come, as on a slow connection: how long until another try. */
  failed(version: string, now: number): number {
    const tries = (this.late.get(version)?.tries ?? 0) + 1;
    const wait = waitAfter(tries);
    this.late.set(version, { tries, again: now + wait });
    return wait;
  }
}

/** A JPEG for an image element: the window takes pictures only from data. */
export function jpegUrl(bytes: Uint8Array): string {
  let text = '';
  for (let at = 0; at < bytes.length; at += 8192) text += String.fromCharCode(...bytes.subarray(at, at + 8192));
  return `data:image/jpeg;base64,${btoa(text)}`;
}
