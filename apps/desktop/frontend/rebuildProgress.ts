/**
 * Progress of a catalog rebuild from the channel (UI-03), as the session
 * reports it: a phase and how far it is, with `total` 0 when the phase has
 * no total. The time left comes from the speed observed in the window.
 */
export type RebuildPhase = 'channel' | 'checkpoint' | 'history' | 'events';
/** `messages`: how many the history phase has read so far. */
export type Rebuild = { phase: RebuildPhase; done: number; total: number; messages?: number };
type Transfer = { direction: 'upload' | 'download'; done: number; total: number };
export type Sample = { at: number; done: number };
export type Tracker = { phase: RebuildPhase | null; samples: Sample[] };

/** Samples older than this are forgotten: the estimate follows the recent speed. */
export const WINDOW_MS = 20_000;
/** No estimate before this much has been observed. */
export const MIN_SPAN_MS = 2_000;

export const emptyTracker: Tracker = { phase: null, samples: [] };

/**
 * How far the phase is, in its own unit. The session counts the checkpoint
 * part by part; the bytes of the part downloading now come from the
 * transfer progress, never beyond the total.
 */
export function doneOf(rebuild: Rebuild, transfer: Transfer | null): number {
  if (rebuild.phase === 'checkpoint' && rebuild.total > 0 && transfer?.direction === 'download') {
    return Math.min(rebuild.total, rebuild.done + transfer.done);
  }
  return rebuild.done;
}

/** Whole percent, or null when the phase has no total. */
export function percentOf(done: number, total: number): number | null {
  return total > 0 ? Math.min(100, Math.floor((done / total) * 100)) : null;
}

/** Adds a sample when the value moves; a new phase or a step back starts over. */
export function track(tracker: Tracker, phase: RebuildPhase, done: number, now: number): Tracker {
  const last = tracker.samples[tracker.samples.length - 1];
  if (tracker.phase !== phase || (last && done < last.done)) return { phase, samples: [{ at: now, done }] };
  if (last && last.done === done) return tracker;
  const samples = [...tracker.samples, { at: now, done }];
  // Keep at least two samples, however old, so a slow phase still has a speed.
  while (samples.length > 2 && now - samples[0].at > WINDOW_MS) samples.shift();
  return { phase, samples };
}

/**
 * Seconds left at the speed observed since the oldest sample kept, counting
 * the time since the last change too (a stall slows the estimate down).
 * Null until enough has been observed or when nothing has moved.
 */
export function secondsLeft(tracker: Tracker, total: number, now: number): number | null {
  const first = tracker.samples[0];
  const last = tracker.samples[tracker.samples.length - 1];
  if (!first || !last || total <= 0 || now - first.at < MIN_SPAN_MS) return null;
  const rate = (last.done - first.done) / ((now - first.at) / 1000);
  if (rate <= 0) return null;
  return Math.max(0, (total - last.done) / rate);
}
