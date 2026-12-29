import assert from 'node:assert/strict';
import test from 'node:test';
import { byFolder, change, exclusionSummary, folderName, hasChanges, idle, mark, needsRows, percent, reason, sampled, sentBytes, speed, visibleRows, working } from '../frontend/sync.ts';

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

test('the bytes sent grow with what is moving and never go back', () => {
  const status = { ...idle, bytes: 1000, uploaded_bytes: 200, pending_bytes: 800 };
  const up = (done, total) => ({ direction: 'upload', done, total });
  assert.equal(sentBytes(status, up(100, 800), 0), 300);
  assert.equal(sentBytes(status, null, 300), 300);
  assert.equal(sentBytes(status, { direction: 'download', done: 500, total: 500 }, 0), 200);
  // Something bigger than what is on its way is not this sync's to count.
  assert.equal(sentBytes(status, up(500, 5000), 0), 200);
  assert.equal(sentBytes({ ...status, pending_bytes: 5000 }, up(4000, 5000), 0), 1000);
  assert.equal(percent(status, 300), 30);
  assert.equal(percent({ ...idle, files: 4, uploaded: 1 }, 0), 25);
});

test('the speed needs a few seconds of samples', () => {
  let samples = sampled([], 0, 0);
  samples = sampled(samples, 1000, 500);
  assert.equal(speed(samples), 0);
  samples = sampled(samples, 4000, 2000);
  assert.equal(speed(samples), 500);
  assert.equal(sampled(samples, 40_000, 3000).length, 1);
});

test('a folder that waits outweighs a sync running', () => {
  assert.equal(mark(idle), null);
  assert.equal(mark({ ...idle, phase: 'applying' }), null);
  assert.equal(mark({ ...idle, phase: 'applying', automatic: true }), 'running');
  assert.equal(mark({ ...idle, phase: 'applying', automatic: true, waiting: 1 }), 'paused');
});

test('what is left out reads on one line', () => {
  assert.equal(exclusionSummary({ folders: [], extensions: [] }), '');
  assert.equal(exclusionSummary({ folders: ['Raw', 'Backup/old'], extensions: ['iso', 'tmp'] }), 'Raw, Backup\\old - .iso, .tmp');
  assert.equal(exclusionSummary({ folders: [], extensions: ['iso'] }), '.iso');
});

test('the files of a preview are under their folder, those of the synced one first met', () => {
  const rows = ['Mare/a.jpg', 'elenco.txt', 'Mare/Sub/b.jpg', 'Mare/c.jpg'].map((path) => ({ path, kind: 'new', size: 1 }));
  assert.deepEqual(byFolder(rows).map(({ key, files }) => [key, files.map((file) => file.path)]),
    [['Mare', ['Mare/a.jpg', 'Mare/c.jpg']], ['', ['elenco.txt']], ['Mare/Sub', ['Mare/Sub/b.jpg']]]);
  assert.deepEqual(['new', 'moved', 'other'].map(change), ['new', 'moved', 'new']);
});
