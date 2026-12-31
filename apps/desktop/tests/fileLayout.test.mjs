import assert from 'node:assert/strict';
import test from 'node:test';
import { BAR_ROOM, fileLayout, roomUnderBar } from '../frontend/fileLayout.ts';

const list = (count, at) => fileLayout({ count, at, lineHeight: 32 });
// 4 columns of 100 px, lines of 120 px, a divider of 40 px.
const grid = (count, at) => fileLayout({ count, at, columns: 4, columnWidth: 100, lineHeight: 120, dividerHeight: 40 });
const rows = (top, bottom) => ({ left: 10, right: 20, top, bottom });

test('in a list the divider takes a row of its own between the groups', () => {
  const layout = list(5, 2);
  assert.equal(layout.divider, 2);
  assert.equal(layout.height, 6 * 32);
  assert.equal(layout.dividerTop, 64);
  assert.deepEqual([0, 1, 2, 3, 4].map(layout.topOf), [0, 32, 96, 128, 160]);
  // The first entry after the divider keeps it in view.
  assert.deepEqual([1, 2, 3].map(layout.scrollTopOf), [32, 64, 128]);
  assert.deepEqual([0, 63, 64, 95, 96, 130].map(layout.firstAt), [0, 1, 2, 2, 2, 3]);
});

test('a list without a second group, or with only the second', () => {
  for (const at of [null, undefined, 5, -1]) {
    const layout = list(5, at);
    assert.equal(layout.divider, null);
    assert.equal(layout.height, 5 * 32);
    assert.equal(layout.topOf(4), 128);
  }
  const onlyInside = list(3, 0);
  assert.equal(onlyInside.height, 4 * 32);
  assert.equal(onlyInside.dividerTop, 0);
  assert.equal(onlyInside.topOf(0), 32);
});

test('only the lines in view and a margin are drawn', () => {
  assert.deepEqual(list(10_000).drawn(3200, 320, 12), [88, 123]);
  assert.deepEqual(list(10).drawn(0, 320, 12), [0, 10]);
  assert.deepEqual(list(0).drawn(0, 320, 12), [0, 0]);
  assert.deepEqual(grid(10_000).drawn(1200, 600, 2), [32, 72]);
  assert.deepEqual(grid(10_000).drawn(299_900, 600, 2), [9988, 10_000]);
  // Scrolled past the end, after the list got shorter: nothing breaks.
  assert.deepEqual(grid(3).drawn(90_000, 600, 2), [3, 3]);
  assert.equal(grid(0).firstAt(0), 0);
});

test('in the grid the second group starts on a new line, below the divider', () => {
  const layout = grid(11, 6); // 0-3, 4-5, divider, 6-9, 10
  assert.equal(layout.dividerTop, 240);
  assert.equal(layout.height, 4 * 120 + 40);
  assert.deepEqual([3, 4, 5, 6, 9, 10].map(layout.topOf), [0, 120, 120, 280, 280, 400]);
  assert.deepEqual([5, 6, 9, 10].map(layout.scrollTopOf), [120, 240, 240, 400]);
});

test('up and down keep the column, or stop at the end of a shorter line', () => {
  const layout = grid(11, 6);
  assert.equal(layout.vertical(1, 1), 5);
  assert.equal(layout.vertical(3, 1), 5, 'a shorter line');
  assert.equal(layout.vertical(5, 1), 7, 'across the divider');
  assert.equal(layout.vertical(7, -1), 5);
  assert.equal(layout.vertical(9, 1), 10);
  assert.equal(layout.vertical(10, 1), 10, 'the last line');
  assert.equal(layout.vertical(2, -1), 2, 'the first line');
  assert.deepEqual([list(3).vertical(0, 1), list(3).vertical(2, 1), list(3).vertical(1, -1)], [1, 2, 0]);
});

test('the band selects every row it touches, cut to the rows there are', () => {
  assert.deepEqual(list(10).touched(rows(8, 68)), [0, 1, 2]);
  assert.deepEqual(list(10).touched(rows(38, 43)), [1]);
  assert.deepEqual(list(5).touched(rows(-22, 1968)), [0, 1, 2, 3, 4]);
  assert.deepEqual(list(5).touched(rows(468, 568)), []);
  assert.deepEqual(list(5).touched(rows(-32, -12)), [], 'only the header');
  assert.deepEqual(list(0).touched(rows(8, 68)), []);
});

test('the search divider is never selected', () => {
  const layout = list(6, 3); // entries 0-2, the divider, entries 3-5
  assert.deepEqual(layout.touched(rows(70, 140)), [2, 3]);
  assert.deepEqual(layout.touched(rows(100, 120)), []);
  assert.deepEqual(layout.touched(rows(0, 220)), [0, 1, 2, 3, 4, 5]);
});

test('in the grid the band takes only the columns it touches', () => {
  assert.deepEqual(grid(20).touched({ left: 110, right: 250, top: 10, bottom: 130 }), [1, 2, 5, 6]);
  assert.deepEqual(grid(6).touched({ left: 150, right: 390, top: 130, bottom: 200 }), [5]);
  assert.deepEqual(grid(6).touched({ left: 410, right: 450, top: 0, bottom: 200 }), [], 'right of the last column');
  assert.deepEqual(grid(6).touched({ left: -20, right: 5, top: 0, bottom: 200 }), [0, 4]);
  assert.deepEqual(grid(11, 6).touched({ left: 110, right: 120, top: 130, bottom: 300 }), [5, 7]);
});

test('only a horizontal scrollbar drawn over the list leaves room under it', () => {
  const wide = { scrollWidth: 620, clientWidth: 560, offsetHeight: 400 };
  assert.equal(roomUnderBar({ ...wide, clientHeight: 400 }), BAR_ROOM);
  assert.equal(roomUnderBar({ ...wide, clientHeight: 385 }), 0);
  assert.equal(roomUnderBar({ ...wide, scrollWidth: 560, clientHeight: 400 }), 0);
});
