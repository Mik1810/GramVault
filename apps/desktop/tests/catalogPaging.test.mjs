import assert from 'node:assert/strict';
import test from 'node:test';
import { canAppendCatalogPage, sameCatalogList } from '../frontend/catalogPaging.ts';

const first = { folder: 'a', prefix: '', cursor: null, trash: false, sort: 'name', descending: false, generation: 1 };
const next = { ...first, cursor: 'next-a' };

test('only the next cursor of the displayed list can append', () => {
  assert.equal(canAppendCatalogPage(next, first, 'next-a'), true);
  assert.equal(canAppendCatalogPage(first, first, 'next-a'), false);
  assert.equal(canAppendCatalogPage(next, first, 'later-a'), false);
  assert.equal(canAppendCatalogPage(next, first, null), false);
});

test('changing folder, search, trash, ordering or generation invalidates a prior cursor', () => {
  for (const change of [{ folder: 'b' }, { prefix: 'query' }, { trash: true }, { sort: 'size' }, { descending: true }, { generation: 2 }]) {
    const replacement = { ...first, ...change };
    assert.equal(sameCatalogList(replacement, first), false, JSON.stringify(change));
    assert.equal(canAppendCatalogPage(next, replacement, 'next-a'), false, JSON.stringify(change));
  }
});

test('pagination shares the normalized search used by the catalog', () => {
  const searched = { ...first, prefix: ' query ' };
  assert.equal(canAppendCatalogPage({ ...next, prefix: 'query' }, searched, 'next-a'), true);
});
