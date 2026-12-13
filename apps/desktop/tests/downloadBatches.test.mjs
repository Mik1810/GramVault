import assert from 'node:assert/strict';
import test from 'node:test';
import { submitDownloadBatches } from '../frontend/downloadBatches.ts';

const nodes = Array.from({ length: 2001 }, (_, index) => String(index));
const busy = { error: { code: 'busy_retry' }, unconfirmed: false };
const immediate = async () => {};

test('a busy second group retries only that group after the first commit', async () => {
  const written = new Set();
  const attempts = [];
  const result = await submitDownloadBatches(nodes, async (batch) => {
    attempts.push(batch[0]);
    if (attempts.length === 2) return busy;
    for (const id of batch) {
      assert.equal(written.has(id), false, 'An already committed request was retried');
      written.add(id);
    }
    return { queued: batch.length };
  }, immediate);
  assert.deepEqual(attempts, ['0', '1000', '1000', '2000']);
  assert.deepEqual(result, { queued: nodes.length });
});

test('a persistently busy backend reports the confirmed count and stops', async () => {
  const attempts = [];
  const delays = [];
  const result = await submitDownloadBatches(nodes, async (batch) => {
    attempts.push(batch[0]);
    return batch[0] === '0' ? { queued: 997 } : busy;
  }, async (delay) => delays.push(delay));
  assert.deepEqual(attempts, ['0', '1000', '1000', '1000', '1000']);
  assert.deepEqual(delays, [200, 400, 800]);
  assert.deepEqual(result, { ...busy, queued: 997 });
});

test('a closed session or an unconfirmed reply is never retried', async () => {
  for (const failure of [
    { error: { code: 'session_closed' }, unconfirmed: false },
    { error: { code: 'session_stopped' }, unconfirmed: true },
  ]) {
    const attempts = [];
    const result = await submitDownloadBatches(nodes, async (batch) => {
      attempts.push(batch[0]);
      return batch[0] === '0' ? { queued: 998 } : failure;
    }, immediate);
    assert.deepEqual(attempts, ['0', '1000']);
    assert.deepEqual(result, { ...failure, queued: 998 });
  }
});
