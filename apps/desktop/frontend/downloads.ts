import type { UserError } from './i18n/errors';
import { downloadDir, type Live } from './live';

export type DownloadItem = {
  id: string;
  name: string;
  bytes: number | null;
};

export type DownloadJob = DownloadItem & {
  state: 'queued' | 'running' | 'complete' | 'failed' | 'cancelled';
  at: string;
  result: { saved?: string; error?: UserError } | null;
};

export async function startDownloads(live: Live, items: DownloadItem[]) {
  const snapshot = live.status?.snapshot;
  const vault = (snapshot?.selection ?? snapshot?.saved_selection)?.vault_id;
  if (!snapshot?.vault_open || !vault) return;
  await live.queueDownloads?.(vault, items.map((item) => item.id), downloadDir());
}
