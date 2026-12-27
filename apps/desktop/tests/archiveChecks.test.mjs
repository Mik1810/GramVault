import assert from 'node:assert/strict';
import test from 'node:test';
import { checkFailure, checkPercent, checkRows, listProblems, nextCheck, readAutoCheck, worthTelling } from '../frontend/archiveChecks.ts';

const run = (over = {}) => ({ since: '2026-12-20T10:00:00Z', finished_at: '2026-12-20T10:01:00Z', finished_unix: 1_797_760_860, files: 10, detail: {}, ...over });
const none = { count: 0, names: [] };
const status = (over = {}) => ({
  files: 10, bytes: 1000, catalog: run({ detail: { findings: [] } }), presence: run(), content: null,
  missing: none, presence_unchecked: 0, verified: 0, damaged: none, content_unchecked: 10, content_unchecked_bytes: 1000, ...over,
});
const tones = (value, running = null) => checkRows(value, running).map((row) => row.tone);

test('nothing is in order before it was checked', () => {
  assert.deepEqual(tones(undefined), ['none', 'none', 'none']);
  assert.ok(checkRows(status({ catalog: null, presence: null }), null).every((row) => row.never));
  // Contents never read are "never checked", not ten files left out.
  assert.equal(checkRows(status(), null)[2].unchecked, 0);
});

test('missing, damaged and unchecked files stay apart, each in its row', () => {
  const found = status({
    missing: { count: 2, names: ['a', 'b'] }, presence_unchecked: 3, content: run(), verified: 4, damaged: { count: 1, names: ['c'] }, content_unchecked: 3,
  });
  assert.deepEqual(tones(found), ['ok', 'warn', 'warn']);
  const [, presence, content] = checkRows(found, null);
  assert.deepEqual([presence.bad.count, presence.unchecked, content.bad.count, content.unchecked], [2, 3, 1, 3]);
  assert.deepEqual(tones(status({ presence_unchecked: 3, content: run({ finished_at: null }) })), ['ok', 'none', 'none']);
  assert.deepEqual(tones(status({ content: run(), content_unchecked: 0, verified: 10 })), ['ok', 'ok', 'ok']);
  // A deletion heard of while open, before any check.
  assert.equal(tones(status({ presence: null, missing: { count: 1, names: ['a'] } }))[1], 'warn');
});

test('"all" files are said only when none is missing or left out', () => {
  const whole = (over) => checkRows(status({ content: run(), content_unchecked: 0, verified: 10, ...over }), null)[2].whole;
  assert.equal(whole({}), true);
  assert.equal(whole({ missing: { count: 1, names: ['a'] } }), false);
  assert.equal(whole({ content_unchecked: 2 }), false);
});

test('the list of files does not repeat what the presence says', () => {
  const findings = [{ code: 'file_without_copy', severity: 'error' }, { code: 'root', severity: 'error' }, { code: 'read_only', severity: 'warning' }];
  assert.deepEqual(listProblems({ findings }), ['root']);
  assert.deepEqual(listProblems(null), []);
});

test('only the part going on is busy', () => {
  const state = { scope: 'full', automatic: false, stage: 'presence', done: 1, total: 3, paused: null };
  assert.deepEqual(tones(status(), state), ['ok', 'busy', 'none']);
  assert.equal(checkPercent(state), 33);
  assert.equal(checkPercent({ ...state, total: 0 }), null);
});

test('the next automatic check has a date only when one is ahead', () => {
  const last = 1_797_760_860, day = 86_400;
  assert.equal(nextCheck(7, status(), (last + day) * 1000).getTime(), (last + 7 * day) * 1000);
  assert.equal(nextCheck(7, status(), (last + 8 * day) * 1000), null);
  assert.equal(nextCheck(7, status(), (last - day) * 1000), null);
  assert.equal(nextCheck(7, status({ presence: null }), last * 1000), null);
  assert.deepEqual([null, '7', '30', '9', 'x'].map(readAutoCheck), [0, 7, 30, 0, 0]);
});

test('a failure is shown only for its own archive and until another check runs', () => {
  const error = { code: 'network' };
  const end = { vault_id: 'a', automatic: false, error };
  assert.equal(checkFailure(end, 'a', null), error);
  assert.equal(checkFailure(end, 'b', null), null);
  assert.equal(checkFailure(end, null, null), null);
  assert.equal(checkFailure({ vault_id: 'a' }, 'a', null), null);
  assert.equal(checkFailure(undefined, 'a', null), null);
  assert.equal(checkFailure(end, 'a', { scope: 'quick', automatic: false, stage: 'catalog', done: 0, total: 0, paused: null }), null);
  assert.equal(worthTelling(end), true);
});

test('a file of the wrong size is damaged before any full check', () => {
  const [, , content] = checkRows(status({ damaged: { count: 1, names: ['a'] } }), null);
  assert.deepEqual([content.tone, content.never, content.unchecked], ['warn', false, 0]);
});

test('an automatic check is told outside Settings only with a problem', () => {
  const missing = { missing: { count: 1, names: ['a'] } };
  assert.equal(worthTelling({ ...status(missing), automatic: true }), true);
  assert.equal(worthTelling({ ...status(missing), automatic: false }), false);
  assert.equal(worthTelling({ ...status({ damaged: missing.missing, content: run() }), automatic: true }), false);
  assert.equal(worthTelling({ ...status(), automatic: true }), false);
});
