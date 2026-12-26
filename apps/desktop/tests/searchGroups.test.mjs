import assert from 'node:assert/strict';
import test from 'node:test';
import { highlightParts, insideStart } from '../frontend/searchGroups.ts';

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

test('the highlight splits the name by UTF-16 offsets and ignores invalid ranges', () => {
  assert.deepEqual(highlightParts('Bonifico marzo.pdf', [4, 6]), ['Boni', 'fi', 'co marzo.pdf']);
  assert.deepEqual(highlightParts('😀 Firma.png', [3, 5]), ['😀 ', 'Fi', 'rma.png']);
  for (const range of [null, undefined, [2, 2], [3, 1], [0, 99], [-1, 2], [0.5, 2]]) {
    assert.equal(highlightParts('Firma', range), null, JSON.stringify(range));
  }
});
