import assert from 'node:assert/strict';
import test from 'node:test';
import { clock, decoderMissing, loadedUntil, mediaKind, playsOn, startAfresh } from '../frontend/media.ts';

test('files are told apart by the end of their name', () => {
  assert.equal(mediaKind('Vacanze.2026.MP4'), 'video');
  assert.equal(mediaKind('brano.flac'), 'audio');
  assert.equal(mediaKind('filmino.avi'), 'unsupported');
  for (const name of ['tesi.pdf', 'mp4', '.mp3', 'senza punto', 'a.']) assert.equal(mediaKind(name), null, name);
});

test('times are short, with hours only when there are some', () => {
  assert.equal(clock(0), '0:00');
  assert.equal(clock(187.9), '3:07');
  assert.equal(clock(3753), '1:02:33');
  // The length is unknown until the file has started to arrive.
  assert.equal(clock(NaN), '0:00');
  assert.equal(clock(Infinity), '0:00');
});

test('only what arrived without a gap from here counts', () => {
  const ranges = (...list) => ({ length: list.length, start: (n) => list[n][0], end: (n) => list[n][1] });
  assert.equal(loadedUntil(ranges([0, 20], [60, 90]), 10), 20);
  assert.equal(loadedUntil(ranges([0, 20], [60.2, 90]), 60), 90);
  assert.equal(loadedUntil(ranges([0, 20], [60, 90]), 40), 40);
  assert.equal(loadedUntil(ranges(), 5), 5);
});

test('a missing decoder is told apart from a format nobody plays', () => {
  const nothing = () => '';
  const but = (...missing) => (type) => (missing.some((part) => type.includes(part)) ? '' : 'maybe');
  assert.equal(decoderMissing('Film.MP4', nothing), true);
  assert.equal(decoderMissing('Film.mp4', but()), false);
  assert.equal(decoderMissing('Film.mp4', but('avc1')), true);
  assert.equal(decoderMissing('brano.m4a', but('mp4a')), true);
  for (const name of ['clip.webm', 'film.mkv', 'brano.mp3', 'brano.flac']) assert.equal(decoderMissing(name, but('avc1', 'mp4a')), false, name);
  // Without the basic part nothing plays, whatever is said of the rest.
  assert.equal(decoderMissing('brano.mp3', but('vorbis')), true);
});

test('the wait is over once the film has really moved on', () => {
  assert.equal(playsOn(4.1, 4.1), false);
  assert.equal(playsOn(4.1, 4.2), false);
  assert.equal(playsOn(4.1, 4.4), true);
  // After a jump back it counts from the new place.
  assert.equal(playsOn(14, 3), false);
});

test('past the end, Linux goes on in a new element', () => {
  assert.equal(startAfresh(false, true, 20, 20), 0);
  assert.equal(startAfresh(false, true, 5, 20), 5);
  assert.equal(startAfresh(false, true, -5, 20), 0);
  assert.equal(startAfresh(false, false, 5, 20), null);
  assert.equal(startAfresh(true, true, 20, 20), null);
});
