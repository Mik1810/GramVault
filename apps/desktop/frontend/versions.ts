// The versions of a file as the window lists them (#115).

export type FileVersion = {
  version: string;
  current: boolean;
  added_at: string;
  size: number;
  /** It has the content the file has now: restoring it changes nothing. */
  same_as_current: boolean;
  /** Its content is still on the channel, as far as the catalog knows. */
  usable: boolean;
};
/** `revision` is what a restore chosen from this list must still find. */
export type FileVersions = { revision: number; versions: FileVersion[] };

/** What a row says beside its date, if anything. */
export function versionNote(item: FileVersion): 'current' | 'unavailable' | 'same' | null {
  if (item.current) return 'current';
  if (!item.usable) return 'unavailable';
  return item.same_as_current ? 'same' : null;
}

export function restorable(item: FileVersion | undefined): boolean {
  return !!item && item.usable && !item.current && !item.same_as_current;
}

/**
 * The row the dialog starts on: the latest that can be restored, else the
 * first that can be downloaded.
 */
export function firstChoice(versions: readonly FileVersion[]): string | null {
  return (versions.find(restorable) ?? versions.find((item) => item.usable))?.version ?? null;
}

/** The picked version while it can be used; never another in its place. */
export function chosenVersion(versions: readonly FileVersion[], picked: string | null): FileVersion | undefined {
  return versions.find((item) => item.version === picked && item.usable);
}

/** Another version was added in the same minute: only the seconds tell them apart. */
export function needsSeconds(versions: readonly FileVersion[], item: FileVersion): boolean {
  return versions.some((other) => other.version !== item.version && versionStamp(other.added_at) === versionStamp(item.added_at));
}

/** The local date and time for a file name: no colon, which Windows forbids. */
export function versionStamp(addedAt: string, seconds = false): string {
  const at = new Date(addedAt);
  const two = (value: number) => String(value).padStart(2, '0');
  return `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())} ${two(at.getHours())}.${two(at.getMinutes())}${seconds ? `.${two(at.getSeconds())}` : ''}`;
}
