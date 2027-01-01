import assert from 'node:assert/strict';
import test from 'node:test';
import { importPercent, queuedElsewhere, transferCount } from '../frontend/importProgress.ts';

const saved = { paused: false, done: 0, total: 1, moved: 0, bytes: 10, queued: 0, name: 'a.zip' };

test('the bar follows the bytes, and the files when there are none', () => {
  assert.equal(importPercent({ ...saved, moved: 5 }), 50);
  assert.equal(importPercent({ ...saved, moved: 12 }), 100);
  assert.equal(importPercent({ ...saved, bytes: 0, done: 1, total: 4 }), 25);
  assert.equal(importPercent({ ...saved, bytes: 0, total: 0 }), 0);
});

test('a file being imported counts once', () => {
  assert.equal(transferCount({ saved }), 1);
  assert.equal(transferCount({ pending_operations: 1, saved: { ...saved, queued: 1 } }), 1);
  // Paused: its uploads are no longer among the pending ones.
  assert.equal(transferCount({ pending_operations: 0, saved: { ...saved, paused: true } }), 1);
  assert.equal(transferCount({ pending_operations: 5, interrupted_jobs: 1, pending_downloads: 2, saved: { ...saved, done: 35, total: 100, queued: 3 } }), 70);
  assert.equal(transferCount({ pending_operations: 2, saved: null }), 2);
  assert.equal(transferCount(null), 0);
});

test('the uploads of the import are not told as edits in the queue', () => {
  assert.equal(queuedElsewhere({ pending_operations: 1, saved: { ...saved, queued: 1 } }), 0);
  assert.equal(queuedElsewhere({ pending_operations: 3, saved: { ...saved, queued: 1 } }), 2);
  // The two are not counted at the same moment.
  assert.equal(queuedElsewhere({ pending_operations: 0, saved: { ...saved, queued: 1 } }), 0);
  assert.equal(queuedElsewhere({ pending_operations: 2, saved: null }), 2);
  assert.equal(queuedElsewhere(null), 0);
});
