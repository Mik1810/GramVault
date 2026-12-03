import { useEffect, useState } from 'react';
import type { UserError } from './i18n/errors';
import { downloadCommand, type Finished, type Live } from './live';

/** A file to download, with what the Transfers page shows of it. */
export type DownloadItem = { id: string; name: string; bytes: number | null };
/** A download that ended in this session. */
export type DownloadDone = DownloadItem & { ok: boolean; error: UserError | null; saved: string | null; at: string };

type State = { current: DownloadItem | null; queued: DownloadItem[]; done: DownloadDone[] };

/** Ended downloads kept for the Recenti list of this session. */
const KEEP_DONE = 30;

/**
 * Downloads run one at a time: the next starts when the previous one has
 * finished, verified or failed. The queue lives in the window for this
 * session; the core only sees one download at a time.
 */
let state: State = { current: null, queued: [], done: [] };
/** The last download result already handled, so none is counted twice. */
let seen: Finished | null = null;
const listeners = new Set<() => void>();

function set(next: State) {
  state = next;
  for (const listener of listeners) listener();
}

export function downloads(): Readonly<State> {
  return state;
}

/** Number of downloads running or waiting, for the Transfers badge. */
export function downloadCount(): number {
  return (state.current ? 1 : 0) + state.queued.length;
}

function begin(live: Live, item: DownloadItem, queued: DownloadItem[]) {
  seen = live.results.find((result) => result.command === 'download_file') ?? seen;
  set({ ...state, current: item, queued });
  void live.send(downloadCommand(item.id)).then((accepted) => {
    // Refused at once (busy, offline): record it and go on with the next.
    if (!accepted && state.current?.id === item.id) finish(live, { ok: false, error: { code: 'busy_retry' }, saved: null });
  });
}

function finish(live: Live, outcome: { ok: boolean; error: UserError | null; saved: string | null }) {
  const ended = state.current;
  const done = ended ? [{ ...ended, ...outcome, at: new Date().toISOString() }, ...state.done].slice(0, KEEP_DONE) : state.done;
  const [next, ...rest] = state.queued;
  set({ current: null, queued: rest, done });
  if (next) begin(live, next, rest);
}

/** Downloads the files in order; added to the end if others are running. */
export function startDownloads(live: Live, items: DownloadItem[]) {
  const fresh = items.filter((item) => item.id !== state.current?.id && !state.queued.some((queued) => queued.id === item.id));
  if (!fresh.length) return;
  if (state.current) {
    set({ ...state, queued: [...state.queued, ...fresh] });
    return;
  }
  const [first, ...rest] = fresh;
  begin(live, first, rest);
}

/** Removes a download that has not started yet. */
export function cancelQueued(id: string) {
  set({ ...state, queued: state.queued.filter((item) => item.id !== id) });
}

/**
 * Follows the results: when the running download ends, it moves to the
 * recent ones and the next one starts. Mounted once with the explorer.
 */
export function useDownloadQueue(live: Live | undefined) {
  const last = live?.results.find((result) => result.command === 'download_file') ?? null;
  useEffect(() => {
    if (!live || !last || last === seen || !state.current) return;
    seen = last;
    const result = (last.result ?? {}) as { saved?: string };
    finish(live, { ok: last.ok, error: last.error, saved: result.saved ?? null });
  }, [last, live]);
}

/** Re-renders the caller whenever the queue changes. */
export function useDownloads(): Readonly<State> {
  const [, tick] = useState(0);
  useEffect(() => {
    const listener = () => tick((value) => value + 1);
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  }, []);
  return state;
}
