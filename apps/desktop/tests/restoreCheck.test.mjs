import assert from 'node:assert/strict';
import test from 'node:test';
import { readRestoreCheck } from '../frontend/restoreCheck.ts';

const same = { same_head: true, same_tree: true, live_head_seq: 412, restored_head_seq: 412 };

test('a restore from a checkpoint that matches this PC has no problem', () => {
  const check = readRestoreCheck({
    source: 'Checkpoint { root: RemoteLocator { chat_id: ChatId(-100), message_id: MessageId(9) }, seq: 380 }',
    replay_applied: 32, replay_invalid: 0, unresolved_events: 0, head_seq: 412, comparison: same,
  });
  assert.deepEqual(check, { checkpoint: 380, replayed: 32, problems: [] });
});

test('a restore from the whole history has no checkpoint', () => {
  const check = readRestoreCheck({ source: 'Bootstrap', replay_applied: 412, comparison: same });
  assert.equal(check.checkpoint, null);
  assert.equal(check.replayed, 412);
});

test('every difference is a problem, with its count', () => {
  const check = readRestoreCheck({
    source: 'Bootstrap', replay_applied: 400, replay_invalid: 2, unresolved_events: 3,
    comparison: { same_head: false, same_tree: false },
  });
  assert.deepEqual(check.problems, [
    { code: 'tree', count: 0 }, { code: 'head', count: 0 }, { code: 'unapplied', count: 3 }, { code: 'invalid', count: 2 },
  ]);
});

test('an unreadable result is not reported as a difference', () => {
  for (const result of [null, undefined, {}, { comparison: 'x', replay_applied: -1, source: 7 }]) {
    assert.deepEqual(readRestoreCheck(result), { checkpoint: null, replayed: 0, problems: [] });
  }
});
