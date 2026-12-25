import assert from 'node:assert/strict';
import test from 'node:test';
import { checkpointButton } from '../frontend/checkpointButton.ts';

const answer = (id, ok, command = 'create_checkpoint') => ({ id, command, ok, result: null, error: ok ? null : { code: 'offline' } });

test('the button keeps running while the checkpoint is published, whatever else runs', () => {
  assert.equal(checkpointButton(null, true, []).making, true);
  assert.equal(checkpointButton('rename', true, []).making, true);
  assert.equal(checkpointButton('create_checkpoint', false, []).making, true);
  assert.equal(checkpointButton(null, undefined, []).making, false);
});

test('only the latest answer shows an error: a success clears an earlier failure', () => {
  const failure = answer(1, false);
  assert.equal(checkpointButton(null, false, [failure]).failed, failure);
  assert.equal(checkpointButton(null, false, [answer(2, true), failure]).failed, undefined);
  assert.equal(checkpointButton(null, false, [answer(3, true, 'rename'), failure]).failed, failure);
});
