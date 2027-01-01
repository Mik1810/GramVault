import assert from 'node:assert/strict';
import test from 'node:test';
import { cancelledImport, readingStep } from '../frontend/reading.ts';

const one = { id: 'a', name: 'Photos', more: 0, files: 0, cancelling: false };

test('an upload being read says how many files it found', () => {
  assert.equal(readingStep(one), 'searching');
  assert.equal(readingStep({ ...one, files: 3 }), 'found');
});

test('an upload being cancelled says how many are still in the queue', () => {
  assert.equal(readingStep({ ...one, files: 3, cancelling: true }), 'removing');
  assert.equal(readingStep({ ...one, cancelling: true }), 'ending');
});

test('the end of a cancelled upload tells what stays in the archive', () => {
  assert.equal(cancelledImport({ files: 2, folders: 1, skipped: [] }), null);
  assert.equal(cancelledImport(null), null);
  assert.deepEqual(cancelledImport({ cancelled: true, files: 0, folders: 0 }), { end: 'nothing', files: 0 });
  assert.deepEqual(cancelledImport({ cancelled: true, files: 12, folders: 2 }), { end: 'files', files: 12 });
  assert.deepEqual(cancelledImport({ cancelled: true, files: 0, folders: 1 }), { end: 'folders', files: 0 });
  // Closed halfway: nothing is known yet of what stays.
  assert.equal(cancelledImport({ cancelled: true, interrupted: true }).end, 'later');
});
