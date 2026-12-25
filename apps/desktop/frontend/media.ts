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

/** `3:07`, or `1:02:33` from an hour on. */
export function clock(seconds: number): string {
  const whole = Number.isFinite(seconds) && seconds > 0 ? Math.floor(seconds) : 0;
  const two = (value: number) => String(value).padStart(2, '0');
  const minutes = Math.floor(whole / 60);
  return minutes < 60 ? `${minutes}:${two(whole % 60)}` : `${Math.floor(minutes / 60)}:${two(minutes % 60)}:${two(whole % 60)}`;
}

/** The end of what has arrived around `time`, from a media element's ranges. */
export function loadedUntil(ranges: { length: number; start: (n: number) => number; end: (n: number) => number }, time: number): number {
  for (let n = 0; n < ranges.length; n += 1) {
    // A frame may start a little after the moment asked.
    if (ranges.start(n) <= time + 0.5 && ranges.end(n) >= time) return ranges.end(n);
  }
  return time;
}
