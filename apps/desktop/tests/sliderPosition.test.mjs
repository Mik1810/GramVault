import assert from 'node:assert/strict';
import test from 'node:test';
import { THUMB, thumbPosition } from '../frontend/sliderPosition.ts';

test('the ends of the run are the first and last option', () => {
  const width = 200 + THUMB;
  assert.equal(thumbPosition(THUMB / 2, width, 2), 0);
  assert.equal(thumbPosition(width - THUMB / 2, width, 2), 2);
  assert.equal(thumbPosition(THUMB / 2 + 100, width, 2), 1);
});

test('positions between options follow the pointer freely', () => {
  const width = 200 + THUMB;
  assert.equal(thumbPosition(THUMB / 2 + 50, width, 2), 0.5);
});

test('outside the track it stops at the ends', () => {
  assert.equal(thumbPosition(-40, 224, 2), 0);
  assert.equal(thumbPosition(900, 224, 2), 2);
  assert.equal(thumbPosition(10, THUMB, 2), 0);
});
