import assert from 'node:assert/strict';
import { test } from 'node:test';
import { autoSaved, onReadSaved, parseAutoSaved, parseReadSaved, readChats, readSaved, readSavedCommand, setAutoSaved, setReadChats, setReadSaved } from '../frontend/readSaved.ts';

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

test('the new files go into one archive, only while the reading is on', () => {
  const to = { vault: 'v', since: 5, name: 'Mine' };
  setReadSaved(false);
  setAutoSaved(to);
  assert.equal(autoSaved(), null);
  setReadSaved(true);
  setAutoSaved(to);
  assert.deepEqual(autoSaved(), to);
  assert.deepEqual(readSavedCommand(true, to), { command: 'read_saved', on: true, auto: { vault_id: 'v', since: 5 } });
  assert.deepEqual(readSavedCommand(false, to), { command: 'read_saved', on: false });
  // Turned on again, the reading does not bring it back.
  setReadSaved(false);
  setReadSaved(true);
  assert.equal(autoSaved(), null);
});

test('the chats have a switch of their own', () => {
  setReadSaved(true);
  assert.equal(readChats(), false);
  let told = 0;
  const stop = onReadSaved(() => { told += 1; });
  setReadChats(true);
  setReadSaved(false);
  stop();
  assert.equal(readChats(), true);
  assert.equal(told, 2);
});

test('a setting that cannot be read is off', () => {
  assert.deepEqual(parseAutoSaved('{"vault":"v","since":5,"name":"Mine"}'), { vault: 'v', since: 5, name: 'Mine' });
  assert.deepEqual(parseAutoSaved('{"vault":"v","since":5}'), { vault: 'v', since: 5, name: null });
  for (const wrong of [null, '', 'on', 'null', '{}', '{"vault":"","since":5}', '{"vault":"v","since":"5"}', '{"vault":"v","since":-1}']) assert.equal(parseAutoSaved(wrong), null);
});
