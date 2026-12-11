import type { UserError } from './i18n/errors';

const MAX_BATCH = 1000;
const RETRY_DELAYS = [200, 400, 800];

type Failure = { error: UserError; unconfirmed: boolean };
type Reply = { queued: number } | Failure;
type BatchResult = { queued: number } & (Failure | { error?: never });

export async function submitDownloadBatches(
  nodes: string[],
  submit: (batch: string[]) => Promise<Reply>,
  wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms)),
): Promise<BatchResult> {
  let queued = 0;
  for (let offset = 0; offset < nodes.length; offset += MAX_BATCH) {
    const batch = nodes.slice(offset, offset + MAX_BATCH);
    let reply = await submit(batch);
    // Busy is a definite refusal. Only repeat this group and only when its
    // previous attempt could not have been written.
    for (const delay of RETRY_DELAYS) {
      if (!('error' in reply) || reply.unconfirmed || reply.error.code !== 'busy_retry') break;
      await wait(delay);
      reply = await submit(batch);
    }
    if ('error' in reply) return { ...reply, queued };
    queued += reply.queued;
  }
  return { queued };
}
