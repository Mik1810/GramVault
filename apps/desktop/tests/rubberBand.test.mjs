import assert from 'node:assert/strict';
import test from 'node:test';
import { bandEntries, bandRows, bandSelection, edgeScroll } from '../frontend/rubberBand.ts';
import { rowLayout } from '../frontend/searchGroups.ts';

test('the band selects every row it touches, whichever way it is drawn', () => {
  // Header 32 px, rows 32 px: row 0 spans 32–64, row 2 spans 96–128.
  assert.deepEqual(bandRows(40, 100, 32, 32, 10), [0, 2]);
  assert.deepEqual(bandRows(100, 40, 32, 32, 10), [0, 2]);
  assert.deepEqual(bandRows(70, 75, 32, 32, 10), [1, 1]);
});

test('it is cut to the rows there are', () => {
  assert.deepEqual(bandRows(10, 2000, 32, 32, 5), [0, 4]);
  assert.equal(bandRows(500, 600, 32, 32, 5), null);
  assert.equal(bandRows(0, 20, 32, 32, 5), null, 'only the header');
  assert.equal(bandRows(40, 100, 32, 32, 0), null);
});

test('the search divider is a row but never selected', () => {
  const layout = rowLayout(6, 3); // entries 0–2, divider row 3, entries 3–5 on rows 4–6
  assert.deepEqual(bandEntries([2, 4], layout.entryAt, 6), [2, 3]);
  assert.equal(bandEntries([3, 3], layout.entryAt, 6), null);
  assert.deepEqual(bandEntries([0, 6], layout.entryAt, 6), [0, 5]);
  const plain = rowLayout(4, null);
  assert.deepEqual(bandEntries([1, 2], plain.entryAt, 4), [1, 2]);
});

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
