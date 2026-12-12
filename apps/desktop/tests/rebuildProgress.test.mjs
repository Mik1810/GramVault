import assert from 'node:assert/strict';
import test from 'node:test';
import { doneOf, emptyTracker, percentOf, secondsLeft, track, WINDOW_MS } from '../frontend/rebuildProgress.ts';

test('the checkpoint adds the bytes of the part downloading now, never beyond the total', () => {
  const rebuild = { phase: 'checkpoint', done: 16, total: 40 };
  assert.equal(doneOf(rebuild, { direction: 'download', done: 10, total: 16 }), 26);
  assert.equal(doneOf(rebuild, { direction: 'download', done: 30, total: 30 }), 40);
  assert.equal(doneOf(rebuild, { direction: 'upload', done: 10, total: 16 }), 16, 'an upload is not the checkpoint');
  assert.equal(doneOf(rebuild, null), 16);
  // Other phases count their own unit only.
  assert.equal(doneOf({ phase: 'events', done: 3, total: 9 }, { direction: 'download', done: 99, total: 99 }), 3);
});

test('a phase without a total has no percentage', () => {
  assert.equal(percentOf(0, 0), null);
  assert.equal(percentOf(1, 3), 33);
  assert.equal(percentOf(5, 3), 100);
});

test('the time left follows the observed speed and appears only after a while', () => {
  let tracker = track(emptyTracker, 'events', 0, 0);
  tracker = track(tracker, 'events', 1, 500);
  assert.equal(secondsLeft(tracker, 100, 1000), null, 'too early');
  tracker = track(tracker, 'events', 5, 2000);
  // 5 changes in 2 s: 2.5 per second, 95 left.
  assert.equal(secondsLeft(tracker, 100, 2000), 38);
  // A stall of 3 s slows the estimate down.
  assert.equal(secondsLeft(tracker, 100, 5000), 95);
});

test('a new phase or a step back starts the samples over', () => {
  let tracker = track(emptyTracker, 'checkpoint', 0, 0);
  tracker = track(tracker, 'checkpoint', 50, 3000);
  tracker = track(tracker, 'events', 0, 3100);
  assert.deepEqual(tracker.samples, [{ at: 3100, done: 0 }]);
  tracker = track(tracker, 'events', 4, 4000);
  tracker = track(tracker, 'events', 2, 4500);
  assert.deepEqual(tracker.samples, [{ at: 4500, done: 2 }]);
  assert.equal(secondsLeft(tracker, 10, 9000), null, 'nothing moved since');
});

test('old samples leave the window but two always remain', () => {
  let tracker = track(emptyTracker, 'events', 0, 0);
  tracker = track(tracker, 'events', 1, 1000);
  tracker = track(tracker, 'events', 2, WINDOW_MS + 5000);
  assert.deepEqual(tracker.samples.map((sample) => sample.done), [1, 2]);
  const same = track(tracker, 'events', 2, WINDOW_MS + 6000);
  assert.equal(same, tracker, 'an unchanged value adds nothing');
});
