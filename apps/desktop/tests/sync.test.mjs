import assert from 'node:assert/strict';
import test from 'node:test';
import { folderName, hasChanges, idle, needsRows, reason, visibleRows, working } from '../frontend/sync.ts';

test('the window polls only while the check or the upload runs', () => {
  assert.deepEqual(['idle', 'scanning', 'ready', 'applying', 'done', 'failed'].filter(working), ['scanning', 'applying']);
});

test('a preview with only new empty folders still has something to do', () => {
  assert.equal(hasChanges(idle), false);
  assert.equal(hasChanges({ ...idle, folders: 1 }), true);
  assert.equal(hasChanges({ ...idle, files: 1 }), true);
});

test('the default archive folder is named like the folder of this PC', () => {
  assert.equal(folderName('C:\\Users\\Anna\\Pictures'), 'Pictures');
  assert.equal(folderName('/home/anna/Documents/'), 'Documents');
});

test('an unknown reason reads as a failure', () => {
  assert.equal(reason('online_only'), 'online_only');
  assert.equal(reason('something new'), 'failed');
});

test('only the rows in view are drawn, within the list', () => {
  assert.deepEqual(visibleRows(0, 240, 32, 1000), [0, 16]);
  assert.deepEqual(visibleRows(3200, 240, 32, 1000), [96, 112]);
  assert.deepEqual(visibleRows(10_000, 240, 32, 20), [20, 20]);
  assert.deepEqual(visibleRows(0, 240, 32, 0), [0, 0]);
});

test('more rows are asked for as the end gets near, and never past the total', () => {
  assert.equal(needsRows(0, 240, 32, 100, 500), false);
  assert.equal(needsRows(2900, 240, 32, 100, 500), true);
  assert.equal(needsRows(2900, 240, 32, 100, 100), false);
  assert.equal(needsRows(0, 240, 32, 0, 3), true);
});
