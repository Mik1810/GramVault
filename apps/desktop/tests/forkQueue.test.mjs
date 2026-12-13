import assert from 'node:assert/strict';
import test from 'node:test';
import { detailedKinds, queuedTotal } from '../frontend/forkQueue.ts';

test('the queue to cancel is counted over every kind', () => {
  assert.equal(queuedTotal({}), 0);
  assert.equal(queuedTotal({ upload: 8, folder: 1, rename: 3 }), 12);
});

test('the kinds are detailed only when there is more than one, in a fixed order', () => {
  assert.deepEqual(detailedKinds({ rename: 3, upload: 8, folder: 1 }), [['upload', 8], ['folder', 1], ['rename', 3]]);
  assert.deepEqual(detailedKinds({ upload: 3 }), [], 'no «3 operations (3 uploads)»');
  assert.deepEqual(detailedKinds({ upload: 0, trash: 2, move: 0 }), []);
  assert.deepEqual(detailedKinds({}), []);
});
