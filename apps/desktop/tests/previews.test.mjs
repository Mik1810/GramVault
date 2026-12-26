import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { jpegUrl, parsePreviews, pictureKind, PictureShelf, writePreviews } from '../frontend/previews.ts';

test('photos, films and PDFs have a picture, by their extension', () => {
  assert.equal(pictureKind('Alba.JPG'), 'photo');
  assert.equal(pictureKind('a.tar.webp'), 'photo');
  assert.equal(pictureKind('Barca.mp4'), 'film');
  assert.equal(pictureKind('Bilancio.PDF'), 'page');
  for (const name of ['a.docx', '.jpg', 'jpg', 'b.mp3', 'c.svg', 'd.ts']) assert.equal(pictureKind(name), null, name);
});

test('the window and the core know the same extensions', () => {
  const lists = [...readFileSync(new URL('../../../crates/app/src/previews.rs', import.meta.url), 'utf8')
    .matchAll(/const (?:PHOTOS|FILMS|PAGES): \[&str; \d+\] = \[([^\]]*)\]/g)].map(([, list]) => [...list.matchAll(/"(\w+)"/g)].map(([, one]) => one));
  assert.equal(lists.length, 3);
  for (const [kind, list] of [['photo', lists[0]], ['film', lists[1]], ['page', lists[2]]]) {
    assert.ok(list.length > 0);
    for (const extension of list) assert.equal(pictureKind(`a.${extension}`), kind, extension);
  }
});

test('previews are on and fill the cell unless chosen otherwise', () => {
  assert.deepEqual(parsePreviews(null), { on: true, fit: 'fill' });
  assert.deepEqual(parsePreviews('strange text'), { on: true, fit: 'fill' });
  for (const setting of [{ on: false, fit: 'whole' }, { on: true, fit: 'whole' }, { on: false, fit: 'fill' }]) {
    assert.deepEqual(parsePreviews(writePreviews(setting)), setting);
  }
});

test('a version is asked for until its picture is here or there is none', () => {
  const shelf = new PictureShelf();
  shelf.put('none', { none: true });
  shelf.put('blurred', { small: 'x' });
  shelf.put('here', { small: 'x', src: 'y' });
  assert.deepEqual(shelf.missing(['new', 'none', 'blurred', 'here'], 0), ['new', 'blurred']);
});

test('one that does not arrive keeps its blurred copy and is asked less and less', () => {
  const shelf = new PictureShelf();
  shelf.put('a', { small: 'x' });
  assert.equal(shelf.failed('a', 1000), 5000);
  assert.deepEqual(shelf.missing(['a'], 5999), []);
  assert.deepEqual(shelf.missing(['a'], 6000), ['a']);
  assert.equal(shelf.failed('a', 6000), 10_000);
  for (let i = 0; i < 20; i++) shelf.failed('a', 0);
  assert.equal(shelf.failed('a', 0), 300_000);
  assert.deepEqual(shelf.get('a'), { small: 'x' });
  shelf.put('a', { src: 'y' });
  assert.equal(shelf.failed('a', 0), 5000);
});

test('those not shown for longest go first, never those in sight', () => {
  const shelf = new PictureShelf(2);
  shelf.put('a', { src: '1' });
  shelf.put('b', { src: '2' });
  shelf.missing(['a'], 0);
  shelf.put('c', { src: '3' });
  assert.equal(shelf.get('b'), undefined);
  assert.ok(shelf.get('a') && shelf.get('c'));
  // A window that shows more than the limit keeps them all.
  assert.deepEqual(shelf.missing(['a', 'c', 'd'], 0), ['d']);
  shelf.put('d', { none: true });
  assert.deepEqual(shelf.missing(['a', 'c', 'd'], 0), []);
});

test('bytes become an address for the image, also when many', () => {
  const bytes = Uint8Array.from({ length: 30_000 }, (_, at) => at % 256);
  const url = jpegUrl(bytes);
  assert.ok(url.startsWith('data:image/jpeg;base64,'));
  assert.deepEqual(new Uint8Array(Buffer.from(url.split(',')[1], 'base64')), bytes);
});
