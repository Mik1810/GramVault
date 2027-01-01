import assert from 'node:assert/strict';
import test from 'node:test';
import { archivePage, dayOf, initials, keyGroups, passwordProblem, worthRetrying } from '../frontend/setupPages.ts';

const calm = { wanted: 'choose', busy: null, reading: false, open: false, last: null, asks: null, channels: null };
const page = (view) => archivePage({ ...calm, ...view });
const done = (command, ok = true) => ({ command, ok });

test('a new archive goes from its name to the window', () => {
  for (const wanted of ['choose', 'name', 'password', 'recovery']) assert.equal(page({ wanted }), wanted);
  assert.equal(page({ wanted: 'name', busy: 'create_archive' }), 'creating');
  assert.equal(page({ wanted: 'name', open: true, last: done('create_archive') }), 'creating');
  assert.equal(page({ wanted: 'name', last: done('create_archive', false) }), 'failed');
  assert.equal(page({ wanted: 'name', busy: 'create_archive', last: done('create_archive', false) }), 'creating');
});

test('the channels are listed, read again and opened on the same page', () => {
  const existing = { wanted: 'existing' };
  assert.equal(page({ ...existing, busy: 'list_channels' }), 'loading');
  assert.equal(page({ ...existing, channels: 0 }), 'none');
  assert.equal(page({ ...existing, channels: 3, busy: 'list_channels' }), 'existing');
  assert.equal(page({ ...existing, channels: 3, busy: 'start' }), 'existing');
  assert.equal(page({ ...existing, channels: 3, busy: 'start', last: done('start', false) }), 'existing');
  assert.equal(page({ busy: 'start' }), 'opening');
});

test('what an opening asks comes first, and its reading has a page', () => {
  const last = done('start');
  for (const asks of ['unlock', 'adopt', 'empty']) assert.equal(page({ wanted: 'existing', channels: 3, asks, last }), asks);
  assert.equal(page({ asks: 'adopt', last, busy: 'adopt_vault' }), 'reading');
  // A wrong password is told where it was written.
  assert.equal(page({ asks: 'unlock', last, busy: 'unlock_archive' }), 'unlock');
  assert.equal(page({ asks: 'unlock', last: done('unlock_archive', false) }), 'unlock');
  assert.equal(page({ asks: 'unlock', last, busy: 'unlock_archive', reading: true }), 'reading');
  assert.equal(page({ asks: 'empty', last, busy: 'initialize_channel' }), 'creating');
  assert.equal(page({ open: true, last: done('adopt_vault') }), 'opening');
  assert.equal(page({ wanted: 'existing', channels: 3, last: done('adopt_vault', false) }), 'failed');
});

test('only what may pass by itself is worth trying again', () => {
  assert.ok(worthRetrying('offline') && worthRetrying(undefined));
  assert.ok(!worthRetrying('no_permission'));
});

test('a password is long enough and written twice the same', () => {
  assert.equal(passwordProblem('short', 'short'), 'minimum');
  assert.equal(passwordProblem(' '.repeat(12), ' '.repeat(12)), 'minimum');
  assert.equal(passwordProblem('long enough now', 'long enough'), 'mismatch');
  assert.equal(passwordProblem('long enough now', 'long enough now'), null);
});

test('a channel without a photo has the initials Telegram gives it', () => {
  assert.equal(initials('Il mio archivio'), 'IA');
  assert.equal(initials('GramVault'), 'G');
  assert.equal(initials('  «foto»  2026 '), 'F2');
  assert.equal(initials('🙂'), '');
});

test('the recovery key is split without losing a letter', () => {
  const key = `AGE-SECRET-KEY-PQ-1${'Q7XK2'.repeat(11)}ABC`;
  const groups = keyGroups(key);
  assert.equal(groups[0], 'AGE-SECRET-KEY-PQ-1');
  assert.equal(groups.join(''), key);
  assert.ok(groups.slice(1).every((group) => group.length <= 5));
  assert.equal(keyGroups('ABCDEFG').join(''), 'ABCDEFG');
});

test('a day is told as people do', () => {
  const now = new Date(2027, 0, 1, 9);
  const at = (...day) => dayOf(new Date(...day).getTime() / 1000, now);
  assert.equal(at(2027, 0, 1, 0, 5), 'today');
  assert.equal(at(2026, 11, 31, 23, 59), 'yesterday');
  assert.equal(at(2026, 11, 30), 'year');
  assert.equal(dayOf(new Date(2027, 2, 3).getTime() / 1000, new Date(2027, 5, 1)), 'day');
});
