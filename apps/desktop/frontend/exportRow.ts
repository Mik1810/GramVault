/**
 * An export going on, in the card of Settings where it is started: what the
 * backend says of it, reduced to what is shown.
 */

export type ExportItem = {
  id: string;
  /** Where it writes; until its folder is made, the one chosen for it. */
  folder: string;
  /** Files written and files in all; null until they are known. */
  done: number | null;
  total: number | null;
  state: 'waiting' | 'running' | 'checking' | 'away';
};

export type ExportRow = {
  detail: 'waiting' | 'running' | 'offline' | 'checking' | 'away';
  /** The part written, 0 to 100; null for no bar. */
  percent: number | null;
  /** Something is being done right now. */
  working: boolean;
};

export function exportRow(item: ExportItem, connected: boolean): ExportRow {
  // What is on the disk is checked, and its folder waited for, without Telegram.
  if (item.state === 'checking') return { detail: 'checking', percent: null, working: true };
  if (item.state === 'away') return { detail: 'away', percent: null, working: false };
  if (!connected) return { detail: 'offline', percent: null, working: false };
  if (item.state !== 'running' || item.done === null || item.total === null) return { detail: 'waiting', percent: null, working: false };
  return { detail: 'running', percent: item.total > 0 ? Math.min(100, Math.floor((item.done / item.total) * 100)) : null, working: true };
}
