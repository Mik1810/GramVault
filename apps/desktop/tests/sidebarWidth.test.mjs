import assert from 'node:assert/strict';
import test from 'node:test';
import { SIDEBAR_WIDTH, clampSidebarWidth, keyedSidebarWidth, parseSidebarWidth } from '../frontend/sidebarWidth.ts';

test('the sidebar stays between its limits, in whole pixels', () => {
  assert.equal(clampSidebarWidth(100), SIDEBAR_WIDTH.min);
  assert.equal(clampSidebarWidth(900), SIDEBAR_WIDTH.max);
  assert.equal(clampSidebarWidth(301.6), 302);
  assert.equal(clampSidebarWidth(Number.NaN), SIDEBAR_WIDTH.normal);
});

test('a saved width is read back, anything else is the default', () => {
  assert.equal(parseSidebarWidth('360'), 360);
  assert.equal(parseSidebarWidth('2000'), SIDEBAR_WIDTH.max);
  assert.equal(parseSidebarWidth(null), SIDEBAR_WIDTH.normal);
  for (const bad of ['', 'wide', '-40', '3e2', '220px']) assert.equal(parseSidebarWidth(bad), SIDEBAR_WIDTH.normal, bad);
});

test('the keyboard moves it by one step and to the limits', () => {
  assert.equal(keyedSidebarWidth(220, 'ArrowRight'), 236);
  assert.equal(keyedSidebarWidth(220, 'ArrowLeft'), 204);
  assert.equal(keyedSidebarWidth(184, 'ArrowLeft'), SIDEBAR_WIDTH.min);
  assert.equal(keyedSidebarWidth(220, 'Home'), SIDEBAR_WIDTH.min);
  assert.equal(keyedSidebarWidth(220, 'End'), SIDEBAR_WIDTH.max);
  assert.equal(keyedSidebarWidth(220, 'Enter'), null);
});
