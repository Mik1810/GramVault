import assert from 'node:assert/strict';
import test from 'node:test';
import { exportRow } from '../frontend/exportRow.ts';

const item = { id: '1', folder: 'E:\\Backup\\Archive', done: 120, total: 340, state: 'running' };

test('a running export shows how much of it is written', () => {
  assert.deepEqual(exportRow(item, true), { detail: 'running', percent: 35, working: true });
});

test('without a connection it waits, and does not look busy', () => {
  assert.deepEqual(exportRow(item, false), { detail: 'offline', percent: null, working: false });
  assert.deepEqual(exportRow({ ...item, state: 'waiting', done: null, total: null }, false).detail, 'offline');
});

test('the final check and a folder that is away do not depend on the connection', () => {
  for (const connected of [true, false]) {
    assert.deepEqual(exportRow({ ...item, state: 'checking', done: 340 }, connected), { detail: 'checking', percent: null, working: true });
    assert.deepEqual(exportRow({ ...item, state: 'away', done: null, total: null }, connected), { detail: 'away', percent: null, working: false });
  }
});

test('one about to go on waits, and an archive with no files has no bar', () => {
  assert.deepEqual(exportRow({ ...item, state: 'waiting' }, true), { detail: 'waiting', percent: null, working: false });
  assert.equal(exportRow({ ...item, done: 0, total: 0 }, true).percent, null);
});
