// What the player in the Details pane can do with a file (#117), from its
// name, and how it writes times.

export type MediaKind = 'video' | 'audio' | 'unsupported';

const KINDS: Record<MediaKind, readonly string[]> = {
  video: ['mp4', 'm4v', 'mov', 'webm', 'mkv', 'ogv'],
  audio: ['mp3', 'm4a', 'aac', 'wav', 'flac', 'ogg', 'oga', 'opus'],
  // Media the window has no decoder for: said before trying.
  unsupported: ['avi', 'wmv', 'mpg', 'mpeg', 'flv', 'vob', 'm2ts', '3gp', 'wma', 'aif', 'aiff', 'amr'],
};

/** Null for a file that is neither a film nor music. */
export function mediaKind(name: string): MediaKind | null {
  const dot = name.lastIndexOf('.');
  if (dot < 1) return null;
  const extension = name.slice(dot + 1).toLowerCase();
  return (Object.keys(KINDS) as MediaKind[]).find((kind) => KINDS[kind].includes(extension)) ?? null;
}

const TYPES: Record<string, string> = {
  mp4: 'video/mp4; codecs="avc1.4D401F"', m4v: 'video/mp4; codecs="avc1.4D401F"', mov: 'video/mp4; codecs="avc1.4D401F"',
  webm: 'video/webm', mkv: 'video/webm', ogv: 'video/ogg',
  mp3: 'audio/mpeg', m4a: 'audio/mp4; codecs="mp4a.40.2"', aac: 'audio/mp4; codecs="mp4a.40.2"',
  wav: 'audio/wav', flac: 'audio/flac', ogg: 'audio/ogg', oga: 'audio/ogg', opus: 'audio/ogg',
};

/** How GramVault was installed, on Linux. */
export type Package = 'system' | 'appimage' | 'flatpak';

/**
 * What to say when the decoder is missing: the AppImage and the Flatpak carry
 * theirs, and a component installed on the system would not help them.
 */
export const decoderText = (from: Package) => (from === 'system' ? 'player.decoder' : 'player.format');

/**
 * Whether the system lacks what a file like this most often needs. On Linux
 * the decoders are packages of their own, and without the basic ones, to
 * which Vorbis belongs, a media element stops the whole page: to be asked
 * before making one play. `can` is the element's own answer.
 */
export function decoderMissing(name: string, can: (type: string) => string): boolean {
  const type = TYPES[name.slice(name.lastIndexOf('.') + 1).toLowerCase()];
  return can('audio/ogg; codecs="vorbis"') === '' || (type !== undefined && can(type) === '');
}

/** `3:07`, or `1:02:33` from an hour on. */
export function clock(seconds: number): string {
  const whole = Number.isFinite(seconds) && seconds > 0 ? Math.floor(seconds) : 0;
  const two = (value: number) => String(value).padStart(2, '0');
  const minutes = Math.floor(whole / 60);
  return minutes < 60 ? `${minutes}:${two(whole % 60)}` : `${Math.floor(minutes / 60)}:${two(minutes % 60)}:${two(whole % 60)}`;
}

/**
 * Whether it plays although it said it was waiting: after a jump, WebKitGTK
 * says so when playing goes on again, and never that the wait is over. A
 * little further on is not enough: the last frames may still be going by.
 */
export const playsOn = (waitingSince: number, time: number) => time > waitingSince + 0.2;

/**
 * Files in which WebKitGTK often loses a jump: it stands still, or goes on
 * from another place. The jump works in a new element.
 */
export const jumpsGetLost = (windows: boolean, name: string) => !windows && /\.(ogg|oga|opus|ogv)$/i.test(name);

/**
 * Whether a jump to `to` got there: a moment after it was at `before`, it
 * plays, near the place asked.
 */
export function jumpArrived({ ended, seeking, currentTime }: { ended: boolean; seeking: boolean; currentTime: number }, before: number, to: number): boolean {
  if (seeking || currentTime < to - 1 || currentTime > to + 5) return false;
  return ended || playsOn(before, currentTime);
}

/**
 * Where a new media element has to start from, or null when the present one
 * can go on. Moving or playing one that reached the end makes WebKitGTK write
 * the whole film to disk, readable once decrypted, whatever `preload` says.
 */
export const startAfresh = (windows: boolean, ended: boolean, to: number, length: number) => (
  windows || !ended ? null : to >= length ? 0 : Math.max(to, 0)
);

/**
 * Whether a jump to `time` that shows `picture`, both moments of the film,
 * missed the right one: a later picture stands still until its moment comes.
 * VLC leaves the first complete picture of an MP4 out of its index, so jumps
 * to before the second one find that. The film is then played from its start,
 * which is worth it only for a moment near there. A film that begins with
 * sound alone has nothing to show before `first`, its earliest picture so far.
 */
export const jumpMissed = (picture: number, first: number, time: number) => first <= time && time <= 60 && picture > time + 0.5;

/** The end of what has arrived around `time`, from a media element's ranges. */
export function loadedUntil(ranges: { length: number; start: (n: number) => number; end: (n: number) => number }, time: number): number {
  for (let n = 0; n < ranges.length; n += 1) {
    // A frame may start a little after the moment asked.
    if (ranges.start(n) <= time + 0.5 && ranges.end(n) >= time) return ranges.end(n);
  }
  return time;
}
