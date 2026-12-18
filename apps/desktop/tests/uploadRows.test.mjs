import assert from 'node:assert/strict';
import test from 'node:test';
import { isUploading, withUploads } from '../frontend/uploadRows.ts';

const folder = (id) => ({ id, parentId: 'root', name: id, kind: 'folder' });
const file = (id) => ({ id, parentId: 'root', name: id, kind: 'file', bytes: '1', revision: '1', versionId: 'v', status: 'available' });
const upload = (id, before) => ({ id, name: `${id}.pdf`, bytes: null, before });

test('an upload goes before the row the catalog names', () => {
  const rows = withUploads([folder('a'), file('b'), file('d')], [upload('c', 'd')], 'root');
  assert.deepEqual(rows.map(({ id }) => id), ['a', 'b', 'c', 'd']);
  assert.equal(rows[2].status, 'uploading');
  assert.equal(rows[2].parentId, 'root');
  assert.equal(rows[2].name, 'c.pdf');
});

test('several before the same row keep the order they came in', () => {
  const rows = withUploads([file('b'), file('z')], [upload('c', 'z'), upload('d', 'z')], 'root');
  assert.deepEqual(rows.map(({ id }) => id), ['b', 'c', 'd', 'z']);
});

test('without a row to go before, or one no longer listed, it goes at the end', () => {
  assert.deepEqual(withUploads([folder('a'), file('b')], [upload('u', null)], 'root').map(({ id }) => id), ['a', 'b', 'u']);
  assert.deepEqual(withUploads([file('b')], [upload('u', 'gone')], 'root').map(({ id }) => id), ['b', 'u']);
  assert.deepEqual(withUploads([], [upload('u', null)], 'root').map(({ id }) => id), ['u']);
});

test('a file already confirmed is never listed twice', () => {
  const rows = withUploads([file('u')], [upload('u', null)], 'root');
  assert.equal(rows.length, 1);
  assert.equal(isUploading(rows[0]), false);
});

test('without uploads the rows are the same list', () => {
  const entries = [folder('a'), file('b')];
  assert.equal(withUploads(entries, [], 'root'), entries);
});

test('only upload rows count as uploading', () => {
  assert.equal(isUploading(withUploads([], [upload('u', null)], 'root')[0]), true);
  assert.equal(isUploading(file('f')), false);
  assert.equal(isUploading(folder('d')), false);
});
