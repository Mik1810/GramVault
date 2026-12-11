import assert from 'node:assert/strict';
import test from 'node:test';
import { readFinishedPoll } from '../frontend/finishedPoll.ts';

test('a retried poll consumes the recovered completions once in completion order', () => {
  const completed = [{ sequence: 10, id: 32 }, { sequence: 11, id: 19 }];
  const response = { finished: completed, finishedThrough: 11, finishedGap: false };
  const recovered = readFinishedPoll(9, response);
  assert.deepEqual(recovered, { finished: completed, through: 11, gap: false });
  assert.deepEqual(readFinishedPoll(recovered.through, response), { finished: [], through: 11, gap: false });
});

test('after overflow the receiver applies available results, reports the gap once and resumes', () => {
  const available = { sequence: 70, id: 0 };
  const overflow = { finished: [available], finishedThrough: 70, finishedGap: true };
  const recovered = readFinishedPoll(4, overflow);
  assert.deepEqual(recovered, { finished: [available], through: 70, gap: true });
  assert.deepEqual(readFinishedPoll(recovered.through, overflow), { finished: [], through: 70, gap: false });

  const next = { sequence: 71, id: 0 };
  assert.deepEqual(readFinishedPoll(recovered.through, {
    finished: [next], finishedThrough: 71, finishedGap: false,
  }), { finished: [next], through: 71, gap: false });
});
