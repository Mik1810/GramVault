import assert from 'node:assert/strict';
import test from 'node:test';
import { DETAILS, SIDEBAR, clampWidth, draggedWidth, keyedWidth, parseWidth } from '../frontend/paneWidth.ts';

test('the sidebar stays between its limits, in whole pixels', () => {
  assert.equal(clampWidth(SIDEBAR, 100), SIDEBAR.min);
  assert.equal(clampWidth(SIDEBAR, 900), SIDEBAR.max);
  assert.equal(clampWidth(SIDEBAR, 301.6), 302);
  assert.equal(clampWidth(SIDEBAR, Number.NaN), SIDEBAR.normal);
});

test('a saved width is read back, anything else is the default', () => {
  assert.equal(parseWidth(SIDEBAR, '360'), 360);
  assert.equal(parseWidth(SIDEBAR, '2000'), SIDEBAR.max);
  assert.equal(parseWidth(SIDEBAR, null), SIDEBAR.normal);
  for (const bad of ['', 'wide', '-40', '3e2', '220px']) assert.equal(parseWidth(SIDEBAR, bad), SIDEBAR.normal, bad);
  assert.equal(parseWidth(DETAILS, '100'), DETAILS.min);
  assert.equal(parseWidth(DETAILS, 'x'), DETAILS.normal);
});

test('the keyboard moves the sidebar edge by one step and to the limits', () => {
  assert.equal(keyedWidth(SIDEBAR, 220, 'ArrowRight'), 236);
  assert.equal(keyedWidth(SIDEBAR, 220, 'ArrowLeft'), 204);
  assert.equal(keyedWidth(SIDEBAR, 184, 'ArrowLeft'), SIDEBAR.min);
  assert.equal(keyedWidth(SIDEBAR, 220, 'Home'), SIDEBAR.min);
  assert.equal(keyedWidth(SIDEBAR, 220, 'End'), SIDEBAR.max);
  assert.equal(keyedWidth(SIDEBAR, 220, 'Enter'), null);
});

test('the Details edge is on the left, so the arrows and the drag go the other way', () => {
  assert.equal(keyedWidth(DETAILS, 260, 'ArrowLeft'), 276);
  assert.equal(keyedWidth(DETAILS, 260, 'ArrowRight'), 244);
  assert.equal(keyedWidth(DETAILS, 228, 'ArrowRight'), DETAILS.min);
  assert.equal(keyedWidth(DETAILS, 260, 'Home'), DETAILS.min);
  assert.equal(keyedWidth(DETAILS, 260, 'End'), DETAILS.max);
  assert.equal(draggedWidth(DETAILS, 260, -100), 360);
  assert.equal(draggedWidth(DETAILS, 260, 500), DETAILS.min);
  assert.equal(draggedWidth(SIDEBAR, 220, 100), 320);
});
