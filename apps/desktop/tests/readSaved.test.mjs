import assert from 'node:assert/strict';
import { test } from 'node:test';
import { onReadSaved, parseReadSaved, readSaved, setReadSaved } from '../frontend/readSaved.ts';

test('the Saved Messages are not read unless the user said so', () => {
  assert.equal(parseReadSaved(null), false);
  assert.equal(parseReadSaved('off'), false);
  assert.equal(parseReadSaved('true'), false);
  assert.equal(parseReadSaved('on'), true);
});

test('a change is told to who listens, also without a storage', () => {
  assert.equal(readSaved(), false);
  let told = 0;
  const stop = onReadSaved(() => { told += 1; });
  setReadSaved(true);
  assert.equal(readSaved(), true);
  setReadSaved(false);
  stop();
  setReadSaved(true);
  assert.equal(told, 2);
});
