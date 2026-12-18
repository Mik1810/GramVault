import assert from 'node:assert/strict';
import test from 'node:test';
import { nextItem, placeMenu, selectionForMenu } from '../frontend/listMenu.ts';

test('the menu opens at the pointer when it fits', () => {
  assert.deepEqual(placeMenu(100, 200, 220, 180, 1280, 800), { left: 100, top: 200 });
});

test('near the right or bottom edge it opens on the other side', () => {
  assert.deepEqual(placeMenu(1200, 700, 220, 180, 1280, 800), { left: 980, top: 520 });
});

test('it never leaves the window, even when larger than the room left', () => {
  assert.deepEqual(placeMenu(100, 50, 220, 900, 1280, 800), { left: 100, top: 4 });
  assert.deepEqual(placeMenu(150, 10, 220, 180, 300, 800), { left: 4, top: 10 });
});

test('a right click on a selected entry keeps the whole selection', () => {
  assert.equal(selectionForMenu(new Set(['a', 'b']), 'b'), null);
});

test('a right click on another entry selects only that one', () => {
  assert.deepEqual(selectionForMenu(new Set(['a', 'b']), 'c'), ['c']);
  assert.deepEqual(selectionForMenu(new Set(), 'c'), ['c']);
});

test('the arrows skip disabled items and wrap around', () => {
  const items = [{}, { disabled: true }, {}, {}];
  assert.equal(nextItem(items, -1, 1), 0);
  assert.equal(nextItem(items, 0, 1), 2);
  assert.equal(nextItem(items, 3, 1), 0);
  assert.equal(nextItem(items, 0, -1), 3);
  assert.equal(nextItem(items, 2, -1), 0);
  assert.equal(nextItem([{ disabled: true }], -1, 1), -1);
  assert.equal(nextItem([], -1, 1), -1);
});
