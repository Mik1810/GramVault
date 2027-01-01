// Which page of the archive is on, and the small things its pages show.

/** What the user went to, while nothing else has to be asked or told. */
export type Wanted = 'choose' | 'name' | 'password' | 'recovery' | 'existing';
export type ArchivePage = Wanted | 'loading' | 'none' | 'creating' | 'opening' | 'reading' | 'unlock' | 'adopt' | 'empty' | 'failed';

export type ArchiveView = {
  wanted: Wanted;
  /** The command at work, if any. */
  busy: string | null;
  /** The catalog is being read from the channel. */
  reading: boolean;
  /** The archive is open: the window is about to change. */
  open: boolean;
  /** The last of the commands about an archive, unless it was set aside. */
  last: { command: string; ok: boolean } | null;
  /** What the last opening asks for. */
  asks: 'unlock' | 'adopt' | 'empty' | null;
  /** How many channels there are, once they are listed. */
  channels: number | null;
};

const creates = (command: string | null | undefined) => command === 'create_archive' || command === 'initialize_channel';

export function archivePage({ wanted, busy, reading, open, last, asks, channels }: ArchiveView): ArchivePage {
  if (creates(busy)) return 'creating';
  if (open) return creates(last?.command) ? 'creating' : 'opening';
  if (busy === 'adopt_vault' || (busy === 'unlock_archive' && reading)) return 'reading';
  if (asks) return asks;
  if (busy === 'start') return wanted === 'existing' ? 'existing' : 'opening';
  if (last && !last.ok) return 'failed';
  if (wanted !== 'existing') return wanted;
  return channels === null ? 'loading' : channels ? 'existing' : 'none';
}

/** What goes away by itself: the same thing can be tried again. */
const passing = new Set(['offline', 'telegram_slow', 'telegram_syncing', 'busy_retry', 'write_check_pending', 'too_many_attempts', 'unexpected']);
export const worthRetrying = (code: string | undefined) => !code || passing.has(code);

/** What is wrong with a new password, before anything is made with it. */
export function passwordProblem(password: string, repeat: string): 'minimum' | 'mismatch' | null {
  if ([...password].length < 12 || !password.trim()) return 'minimum';
  return password === repeat ? null : 'mismatch';
}

/** As Telegram does: the first letter of the first word and of the last one. */
export function initials(title: string): string {
  const letters = title.split(/\s+/).flatMap((word) => word.match(/[\p{L}\p{N}]/u) ?? []);
  return (letters.length > 1 ? letters[0] + letters.at(-1) : letters[0] ?? '').toUpperCase();
}

/** The name of the key, then groups of five to read and write it by hand. */
export function keyGroups(key: string): string[] {
  const start = key.lastIndexOf('-') + 2;
  return start < 2 ? key.match(/.{1,5}/g) ?? [] : [key.slice(0, start), ...key.slice(start).match(/.{1,5}/g) ?? []];
}

/** How to tell a day: today and yesterday by name, the year only when it is another. */
export function dayOf(seconds: number, now: Date): 'today' | 'yesterday' | 'day' | 'year' {
  const day = new Date(seconds * 1000);
  const ago = (days: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() - days).toDateString();
  if (day.toDateString() === ago(0)) return 'today';
  if (day.toDateString() === ago(1)) return 'yesterday';
  return day.getFullYear() === now.getFullYear() ? 'day' : 'year';
}
