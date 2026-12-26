import assert from 'node:assert/strict';
import test from 'node:test';
import { bandSelection, edgeScroll } from '../frontend/rubberBand.ts';

test('with Ctrl the band adds to the selection it started from', () => {
  assert.deepEqual(bandSelection(['b', 'c'], null), ['b', 'c']);
  assert.deepEqual(bandSelection(['b', 'c'], new Set(['a', 'b'])), ['a', 'b', 'c']);
});

test('past the edges the list scrolls, faster further out', () => {
  assert.equal(edgeScroll(300, 100, 600), 0);
  assert.ok(edgeScroll(110, 100, 600) < 0);
  assert.ok(edgeScroll(50, 100, 600) < edgeScroll(110, 100, 600));
  assert.ok(edgeScroll(590, 100, 600) > 0);
  assert.equal(edgeScroll(5000, 100, 600), 24);
});
