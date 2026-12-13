import assert from 'node:assert/strict';
import test from 'node:test';
import { catalogDropFolder } from '../frontend/catalogDrop.ts';

const root = { id: 'root' };
const a = { id: 'a' };
const b = { id: 'b' };

test('a late folder view never supplies the destination for a different request', () => {
  assert.equal(catalogDropFolder('b', [root, a]), null);
  assert.equal(catalogDropFolder('b', [root, b]), 'b');
  assert.equal(catalogDropFolder('a', []), null);
});

test('the root request waits for the root view and accepts an explicit root id', () => {
  assert.equal(catalogDropFolder(null, [root, a]), null);
  assert.equal(catalogDropFolder(null, [root]), 'root');
  assert.equal(catalogDropFolder('root', [root]), 'root');
});
