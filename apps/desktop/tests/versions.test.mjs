import assert from 'node:assert/strict';
import test from 'node:test';
import { chosenVersion, firstChoice, needsSeconds, restorable, versionNote, versionStamp } from '../frontend/versions.ts';

const item = (version, over = {}) => ({
  version, current: false, added_at: '2026-12-22T08:12:00Z', size: 1, same_as_current: false, usable: true, ...over,
});
const current = item('now', { current: true, same_as_current: true });
const same = item('same', { same_as_current: true });
const gone = item('gone', { usable: false });

test('only another content still on the channel can be restored', () => {
  assert.equal(restorable(item('old')), true);
  for (const other of [current, same, gone, undefined]) assert.equal(restorable(other), false);
  assert.deepEqual([current, same, gone, item('old')].map(versionNote), ['current', 'same', 'unavailable', null]);
  // Gone wins over the same content: the row cannot be used at all.
  assert.equal(versionNote(item('x', { usable: false, same_as_current: true })), 'unavailable');
});

test('the dialog starts on the latest version that can be restored', () => {
  assert.equal(firstChoice([current, same, gone, item('a'), item('b')]), 'a');
  assert.equal(firstChoice([current, same]), 'now');
  assert.equal(firstChoice([item('now', { current: true, usable: false }), gone]), null);
  assert.equal(firstChoice([]), null);
});

test('a pick never moves to another version by itself', () => {
  // A version added meanwhile comes first, and the pick stays.
  assert.equal(chosenVersion([item('newer'), item('a'), item('b')], 'b')?.version, 'b');
  assert.equal(chosenVersion([item('a'), item('b', { usable: false })], 'b'), undefined);
  assert.equal(chosenVersion([item('a')], 'purged'), undefined);
  assert.equal(chosenVersion([item('a')], null), undefined);
});

test('the date in a file name is local and has no forbidden character', () => {
  const local = new Date(2026, 0, 5, 8, 7).toISOString();
  assert.equal(versionStamp(local), '2026-01-05 08.07');
  assert.equal(versionStamp(new Date(2026, 0, 5, 8, 7, 3).toISOString(), true), '2026-01-05 08.07.03');
});

test('seconds are shown only to tell versions of the same minute apart', () => {
  const list = ['20:07:10', '20:07:51', '20:08:24'].map((time) => item(time, { added_at: `2026-12-25T${time}Z` }));
  assert.deepEqual(list.map((entry) => needsSeconds(list, entry)), [true, true, false]);
});
