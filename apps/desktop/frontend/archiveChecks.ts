/**
 * What the archive checks (#124) found, reduced to what their card shows:
 * one row each for the list of files, their presence and their content.
 */

import type { UserError } from './i18n/errors';

export type CheckScope = 'quick' | 'full' | 'presence' | 'unverified';
/** The check going on, from the live snapshot. */
export type CheckState = {
  scope: CheckScope; automatic: boolean; stage: 'catalog' | 'presence' | 'content';
  done: number; total: number; paused: 'network' | 'transfers' | null;
};
type Run = { since: string; finished_at: string | null; finished_unix: number | null; files: number; detail: unknown };
type Names = { count: number; names: string[] };
export type CheckStatus = {
  files: number; bytes: number;
  catalog: Run | null; presence: Run | null; content: Run | null;
  missing: Names; presence_unchecked: number;
  verified: number; damaged: Names; content_unchecked: number; content_unchecked_bytes: number;
};

export type Tone = 'ok' | 'warn' | 'none' | 'busy';
export type CheckRow = {
  id: 'catalog' | 'presence' | 'content';
  tone: Tone;
  /** Nothing is known yet. */
  never: boolean;
  /** Files in order, and those with a problem or still to check. */
  good: number;
  /** The good ones are every file of the archive. */
  whole: boolean;
  bad: Names; unchecked: number; uncheckedBytes: number;
  /** Codes of what is wrong with the list of files. */
  problems: string[];
  when: string | null;
};

/** Their files are in the row about the presence. */
const ABOUT_COPIES = new Set(['file_without_copy', 'version_without_copy']);

/** The errors of the catalog check, without those another row tells. */
export function listProblems(detail: unknown): string[] {
  const findings = (detail as { findings?: unknown } | null)?.findings;
  if (!Array.isArray(findings)) return [];
  return (findings as { code?: unknown; severity?: unknown }[])
    .filter((one) => one.severity === 'error' && !ABOUT_COPIES.has(String(one.code)))
    .map((one) => String(one.code));
}

const NOTHING: Names = { count: 0, names: [] };

export function checkRows(status: CheckStatus | undefined, running: CheckState | null): CheckRow[] {
  const row = (id: CheckRow['id'], found: Partial<CheckRow>): CheckRow => {
    const { bad = NOTHING, unchecked = 0, problems = [], never = false } = found;
    const tone: Tone = running?.stage === id ? 'busy'
      : bad.count > 0 || problems.length > 0 ? 'warn' : never || unchecked > 0 ? 'none' : 'ok';
    return { id, good: 0, whole: unchecked === 0, uncheckedBytes: 0, when: null, ...found, bad, unchecked, problems, never, tone };
  };
  if (!status) return (['catalog', 'presence', 'content'] as const).map((id) => row(id, { never: true }));
  const { catalog, presence, content } = status;
  return [
    row('catalog', { never: !catalog, problems: listProblems(catalog?.detail), when: catalog?.finished_at ?? null }),
    row('presence', {
      // A deletion heard of is known without a check.
      never: !presence && status.missing.count === 0,
      good: presence?.files ?? 0, bad: status.missing, unchecked: status.presence_unchecked, when: presence?.finished_at ?? null,
    }),
    row('content', {
      // One of the wrong size is found without reading the contents.
      never: !content && status.damaged.count === 0, good: status.verified, bad: status.damaged,
      // Those missing were not read.
      whole: status.content_unchecked === 0 && status.missing.count === 0,
      unchecked: content ? status.content_unchecked : 0, uncheckedBytes: status.content_unchecked_bytes,
      when: content ? content.finished_at ?? content.since : null,
    }),
  ];
}

/** 0 to 100; null when the length is not known. */
export function checkPercent(state: CheckState): number | null {
  return state.total > 0 ? Math.min(100, Math.floor((state.done / state.total) * 100)) : null;
}

export const AUTO_CHECK_DAYS = [0, 7, 30] as const;
export type AutoCheckDays = (typeof AUTO_CHECK_DAYS)[number];

export function readAutoCheck(saved: string | null): AutoCheckDays {
  return AUTO_CHECK_DAYS.find((days) => String(days) === saved) ?? 0;
}

/** When the next automatic check is due; null when it only waits for a quiet moment. */
export function nextCheck(days: AutoCheckDays, status: CheckStatus | undefined, now: number): Date | null {
  const last = status?.presence?.finished_unix;
  if (!last) return null;
  const next = (last + days * 86_400) * 1000;
  return next > now && last * 1000 <= now ? new Date(next) : null;
}

/** How a check ended: what it found, or why it could not go on. */
export type CheckEnd = Partial<CheckStatus> & { vault_id?: string; automatic?: boolean; error?: UserError };

/**
 * Why the last check of the archive `vault` failed; nothing once another one
 * runs, or after one that ended well.
 */
export function checkFailure(end: unknown, vault: string | null, running: CheckState | null): UserError | null {
  const last = end as CheckEnd | null | undefined;
  return !running && vault !== null && last?.vault_id === vault ? last.error ?? null : null;
}

/** An automatic check with something to say: the user is not looking at Settings. */
export function worthTelling(result: unknown): boolean {
  const status = result as (CheckStatus & CheckEnd) | null;
  if (status?.error) return true;
  return status?.automatic === true && checkRows(status, null).some((row) => row.id !== 'content' && row.tone === 'warn');
}
