/**
 * The chats a file can be imported from, and which of their files are asked
 * for: what the two windows show, without drawing it.
 */

export type ChatRow = {
  chat_id: number;
  /** Empty for an account that was deleted. */
  title: string;
  kind: 'private' | 'group' | 'channel';
  /** Its files cannot be saved. */
  protected: boolean;
  color: number;
  photo: { blurred: string | null } | null;
};

export const FILE_KINDS = ['all', 'documents', 'pictures', 'sounds'] as const;
export type FileKinds = (typeof FILE_KINDS)[number];
export const PERIODS = ['any', 'week', 'month', 'year'] as const;
export type Period = (typeof PERIODS)[number];

const DAY = 86_400;
const DAYS: Record<Exclude<Period, 'any'>, number> = { week: 7, month: 30, year: 365 };

/** As the backend takes it. The same one for every page of a list. */
export function wantedFiles(kinds: FileKinds, period: Period, now: number): { kinds: FileKinds; since: number | null } {
  return { kinds, since: period === 'any' ? null : Math.floor(now / 1000) - DAYS[period] * DAY };
}

const plain = (text: string) => text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

/** The chats whose name has every word of `text`, whatever its accents. */
export function chatsNamed(chats: readonly ChatRow[], text: string): ChatRow[] {
  const words = plain(text).split(/\s+/).filter(Boolean);
  return chats.filter((chat) => { const title = plain(chat.title); return words.every((word) => title.includes(word)); });
}

/** Rows drawn above and below those in sight. */
const MARGIN = 4;

/** The first and the last, excluded, of `count` rows to draw. */
export function rowsInSight(count: number, line: number, top: number, height: number): [first: number, last: number] {
  const within = (value: number) => Math.min(count, Math.max(0, value));
  return [within(Math.floor(top / line) - MARGIN), within(Math.ceil((top + height) / line) + MARGIN)];
}
