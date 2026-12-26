import assert from 'node:assert/strict';
import test from 'node:test';
import { finished, line } from '../frontend/progressText.ts';

test('a download is finished when its bytes are, an upload when it leaves the bar', () => {
  assert.equal(finished('download', { done: 4, total: 5 }), false);
  assert.equal(finished('download', { done: 5, total: 5 }), true);
  assert.equal(finished('upload', { done: 5, total: 5 }), false);
  assert.equal(finished('upload', { done: 5, total: 5, waiting: true }), true);
  assert.equal(finished('upload', { done: 4, total: 5, waiting: true }), false);
  assert.equal(finished('download', null), true);
  assert.equal(finished('upload', null), true);
});

test('a line has one hyphen at most', () => {
  assert.equal(line('', ['4.2 MB of 5.2 MB at 0.8 MB/s'], 'about 1 s'), '4.2 MB of 5.2 MB at 0.8 MB/s - about 1 s');
  assert.equal(line('Sending', ['part 2 of 4', '3 MB of 5 MB'], 'about 1 s'), 'Sending: part 2 of 4, 3 MB of 5 MB - about 1 s');
  assert.equal(line('Downloading', ['', '3 MB of 5 MB'], ''), 'Downloading: 3 MB of 5 MB');
});
