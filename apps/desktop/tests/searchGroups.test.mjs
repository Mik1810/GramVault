import assert from 'node:assert/strict';
import test from 'node:test';
import { highlightParts, insideStart, rowLayout } from '../frontend/searchGroups.ts';

test('the second group starts once, wherever its first page falls', () => {
  assert.equal(insideStart(null, null), null);
  assert.equal(insideStart(null, 3), 3);
  // A page that only continues the first group.
  assert.equal(insideStart({ count: 200, at: null }, null), null);
  // The second group starts inside the appended page.
  assert.equal(insideStart({ count: 200, at: null }, 40), 240);
  // Later pages of the second group keep the first divider.
  assert.equal(insideStart({ count: 400, at: 240 }, 0), 240);
});

test('the divider takes a row of its own between the groups', () => {
  const layout = rowLayout(5, 2);
  assert.equal(layout.divider, 2);
  assert.equal(layout.rows, 6);
  assert.deepEqual([0, 1, 2, 3, 4].map(layout.rowOf), [0, 1, 3, 4, 5]);
  // Row 2 is the divider: the first entry at or after it is entry 2.
  assert.deepEqual([0, 1, 2, 3, 4, 5, 6].map(layout.entryAt), [0, 1, 2, 2, 3, 4, 5]);
});

test('a list without a second group, or with only the second, has no extra row', () => {
  for (const at of [null, undefined, 5, -1]) {
    const layout = rowLayout(5, at);
    assert.equal(layout.divider, null);
    assert.equal(layout.rows, 5);
    assert.equal(layout.rowOf(4), 4);
    assert.equal(layout.entryAt(4), 4);
  }
  const onlyInside = rowLayout(3, 0);
  assert.equal(onlyInside.rows, 4);
  assert.equal(onlyInside.rowOf(0), 1);
});

test('the highlight splits the name by UTF-16 offsets and ignores invalid ranges', () => {
  assert.deepEqual(highlightParts('Bonifico marzo.pdf', [4, 6]), ['Boni', 'fi', 'co marzo.pdf']);
  assert.deepEqual(highlightParts('😀 Firma.png', [3, 5]), ['😀 ', 'Fi', 'rma.png']);
  for (const range of [null, undefined, [2, 2], [3, 1], [0, 99], [-1, 2], [0.5, 2]]) {
    assert.equal(highlightParts('Firma', range), null, JSON.stringify(range));
  }
});
