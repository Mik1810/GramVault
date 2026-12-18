import assert from 'node:assert/strict';
import test from 'node:test';
import { isUploading, withUploads } from '../frontend/uploadRows.ts';

const folder = (id) => ({ id, parentId: 'root', name: id, kind: 'folder' });
const file = (id) => ({ id, parentId: 'root', name: id, kind: 'file', bytes: '1', revision: '1', versionId: 'v', status: 'available' });
const upload = (id) => ({ id, name: `${id}.pdf`, bytes: null });

test('uploads come right after the folders, oldest first', () => {
  const rows = withUploads([folder('a'), folder('b'), file('c')], [upload('u1'), upload('u2')], 'root');
  assert.deepEqual(rows.map(({ id }) => id), ['a', 'b', 'u1', 'u2', 'c']);
  assert.equal(rows[2].status, 'uploading');
  assert.equal(rows[2].parentId, 'root');
  assert.equal(rows[2].name, 'u1.pdf');
});

test('in a folder with only folders or nothing, they go at the end', () => {
  assert.deepEqual(withUploads([folder('a')], [upload('u')], 'root').map(({ id }) => id), ['a', 'u']);
  assert.deepEqual(withUploads([], [upload('u')], 'root').map(({ id }) => id), ['u']);
});

test('a file already confirmed is never listed twice', () => {
  const rows = withUploads([file('u')], [upload('u')], 'root');
  assert.equal(rows.length, 1);
  assert.equal(isUploading(rows[0]), false);
});

test('without uploads the rows are the same list', () => {
  const entries = [folder('a'), file('b')];
  assert.equal(withUploads(entries, [], 'root'), entries);
});

test('only upload rows count as uploading', () => {
  assert.equal(isUploading(withUploads([], [upload('u')], 'root')[0]), true);
  assert.equal(isUploading(file('f')), false);
  assert.equal(isUploading(folder('d')), false);
});
