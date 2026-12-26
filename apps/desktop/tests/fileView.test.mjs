import assert from 'node:assert/strict';
import test from 'node:test';
import { gridCells, parseFileView } from '../frontend/fileView.ts';

test('an unknown saved view is the list', () => {
  assert.equal(parseFileView('large'), 'large');
  for (const saved of [null, '', 'huge']) assert.equal(parseFileView(saved), 'list');
});

test('the columns share the width of the pane', () => {
  const cells = gridCells('large', 808, 13);
  assert.equal(cells.columns, 5);
  assert.equal(cells.columnWidth, 160);
  assert.ok(gridCells('small', 808, 13).columns > cells.columns);
});

test('a pane too narrow still has one column', () => {
  assert.equal(gridCells('large', 60, 13).columns, 1);
  assert.ok(gridCells('large', 0, 13).columnWidth > 0);
});

test('bigger text gives wider and taller cells', () => {
  const normal = gridCells('small', 1000, 13), big = gridCells('small', 1000, 20);
  assert.ok(big.lineHeight > normal.lineHeight);
  assert.ok(big.columns < normal.columns);
});
