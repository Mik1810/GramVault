/**
 * The result of Try a restore (verify_restore) as the backend reports it,
 * reduced to what Maintenance says: whether the archive rebuilt from
 * Telegram matches this PC's, where it started, and what differs.
 */

export type RestoreProblem = { code: 'tree' | 'head' | 'unapplied' | 'invalid'; count: number };

export type RestoreCheck = {
  /** The checkpoint the restore started from; null for the whole history. */
  checkpoint: number | null;
  /** Changes applied after the starting point. */
  replayed: number;
  problems: RestoreProblem[];
};

const number = (value: unknown) => (typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0);

/** The restore result in a shape Maintenance can rely on; missing fields count as no difference. */
export function readRestoreCheck(result: unknown): RestoreCheck {
  const raw = (result ?? {}) as Record<string, unknown>;
  const comparison = (raw.comparison ?? {}) as Record<string, unknown>;
  // The backend writes the source as Rust's Debug text:
  // `Checkpoint { root: …, seq: 412 }` or `Bootstrap`.
  const source = typeof raw.source === 'string' ? raw.source : '';
  const seq = /^Checkpoint\b.*\bseq: (\d+)/.exec(source);
  const problems: RestoreProblem[] = [];
  if (comparison.same_tree === false) problems.push({ code: 'tree', count: 0 });
  if (comparison.same_head === false) problems.push({ code: 'head', count: 0 });
  if (number(raw.unresolved_events)) problems.push({ code: 'unapplied', count: number(raw.unresolved_events) });
  if (number(raw.replay_invalid)) problems.push({ code: 'invalid', count: number(raw.replay_invalid) });
  return { checkpoint: seq ? Number(seq[1]) : null, replayed: number(raw.replay_applied), problems };
}
