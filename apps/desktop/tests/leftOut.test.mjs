import assert from 'node:assert/strict';
import test from 'node:test';
import { allSelected, chosen, initialSelection, leftOutGroups, leftOutRows, selectable, toggle, toggleAll } from '../frontend/leftOut.ts';

const entry = (operation, kind, extra = {}) => ({
  operation, kind, name: operation, to: null, folder: null, state: 'ready', reason: null, left_at: '2026-12-12T11:00:00Z', ...extra,
});

// A folder with two photos, a nested folder with one file, a rename the
// other PC also changed and a change that cannot be made again.
const entries = [
  entry('trip', 'folder'),
  entry('rename', 'rename', { state: 'changed' }),
  entry('alfama', 'upload', { folder: 'trip' }),
  entry('day2', 'folder', { folder: 'trip' }),
  entry('tram', 'upload', { folder: 'day2' }),
  entry('belem', 'upload', { folder: 'trip' }),
  entry('gone', 'trash', { state: 'blocked', reason: 'missing' }),
];

test('files go under their folder, in tree order', () => {
  const rows = leftOutRows(entries);
  assert.deepEqual(rows.map((row) => row.entry.operation), ['trip', 'alfama', 'day2', 'tram', 'belem', 'rename', 'gone']);
  assert.equal(rows.find((row) => row.entry.operation === 'gone').blocked, 'missing');
});

test('what goes into a folder that cannot be made again cannot be made either', () => {
  const rows = leftOutRows([entry('trip', 'folder', { state: 'blocked', reason: 'in_trash' }), entry('alfama', 'upload', { folder: 'trip' })]);
  assert.deepEqual(rows.map((row) => row.blocked), ['in_trash', 'in_trash']);
  assert.deepEqual(selectable(rows), []);
  assert.equal(allSelected(rows, new Set()), false, 'nothing to select');
});

test('each folder is a group with its own files, then the others and what cannot be made', () => {
  const groups = leftOutGroups(leftOutRows(entries));
  assert.deepEqual(groups.map(({ kind, path, files }) => [kind, path.join('/'), files.map((row) => row.entry.operation)]),
    [['folder', 'trip', ['alfama', 'belem']], ['folder', 'trip/day2', ['tram']], ['others', '', ['rename']], ['blocked', '', ['gone']]]);
  const lost = leftOutGroups(leftOutRows([entry('trip', 'folder', { state: 'blocked', reason: 'in_trash' }), entry('alfama', 'upload', { folder: 'trip' })]));
  assert.deepEqual(lost.map(({ kind, files }) => [kind, files.length]), [['blocked', 2]]);
});

test('a group is ticked whole, with the folders it needs', () => {
  const rows = leftOutRows(entries);
  assert.deepEqual([...toggleAll(rows, new Set(), ['day2', 'tram'], true)].sort(), ['day2', 'tram', 'trip']);
  assert.deepEqual([...toggleAll(rows, initialSelection(rows), ['trip', 'alfama', 'belem'], false)], []);
});

test('everything ready starts ticked, a change the other PC touched does not', () => {
  const rows = leftOutRows(entries);
  const start = initialSelection(rows);
  assert.deepEqual([...start].sort(), ['alfama', 'belem', 'day2', 'tram', 'trip']);
  assert.equal(allSelected(rows, start), false);
  assert.equal(allSelected(rows, new Set(selectable(rows))), true);
  assert.ok(!selectable(rows).includes('gone'));
});

test('ticking a file ticks its folders; unticking a folder unticks what it holds', () => {
  const rows = leftOutRows(entries);
  const off = toggle(rows, initialSelection(rows), 'trip', false);
  assert.deepEqual([...off], [], 'the folder takes its files with it');
  const tram = toggle(rows, off, 'tram', true);
  assert.deepEqual([...tram].sort(), ['day2', 'tram', 'trip']);
  assert.deepEqual(chosen(rows, tram), ['trip', 'day2', 'tram'], 'folders first');
  assert.deepEqual([...toggle(rows, tram, 'gone', true)].sort(), ['day2', 'tram', 'trip'], 'a blocked row stays off');
  assert.deepEqual([...toggle(rows, tram, 'day2', false)], ['trip']);
});

test('a later change of a node made here follows its creation, outside its folder', () => {
  const rows = leftOutRows([
    entry('trip', 'folder'),
    entry('photo', 'upload', { folder: 'trip' }),
    entry('budget', 'move', { requires: 'trip' }),
    entry('bin', 'trash', { requires: 'photo' }),
  ]);
  assert.deepEqual(leftOutGroups(rows).map(({ kind, files }) => [kind, files.map((row) => row.entry.operation)]),
    [['folder', ['photo']], ['others', ['budget', 'bin']]]);
  const ticked = toggle(rows, new Set(), 'bin', true);
  assert.deepEqual([...ticked].sort(), ['bin', 'photo', 'trip'], 'the trash brings the upload and its folder');
  assert.deepEqual([...toggle(rows, ticked, 'photo', false)].sort(), ['trip'], 'without the upload, no trash');
  assert.deepEqual([...toggle(rows, new Set(selectable(rows)), 'trip', false)], [], 'without the folder, nothing that needs it');
  const blocked = leftOutRows([entry('scan', 'upload', { state: 'blocked', reason: 'source_missing' }), entry('bin', 'trash', { requires: 'scan' })]);
  assert.deepEqual(blocked.map((row) => row.blocked), ['source_missing', 'source_missing']);
});
