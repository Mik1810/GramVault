import assert from 'node:assert/strict';
import test from 'node:test';
import { SIZES_AT_ONCE, listedSizes, readSizes, sizesToRead, withSizes } from '../frontend/folderSizes.ts';

const folder = (id) => ({ id, kind: 'folder' });
const known = (id, bytes = '5') => ({ id, bytes, files: 1 });
const round = {};

test('a further page reads only its own folders, a new reading reads all again', () => {
  const sizes = withSizes(new Map(), ['a'], [known('a')], round);
  assert.deepEqual(sizesToRead([folder('a'), folder('b'), { id: 'f', kind: 'file' }], sizes, round), ['b']);
  assert.deepEqual(sizesToRead([folder('a')], sizes, {}), ['a']);
  assert.equal(sizes.get('a').bytes, '5');
});

test('a folder left out of the answer loses its old size, the others keep theirs', () => {
  const sizes = withSizes(new Map(), ['a', 'b'], [known('a'), known('b')], round);
  const later = withSizes(sizes, ['a'], [], {});
  assert.deepEqual([...later.keys()], ['b']);
  assert.equal(sizes.has('a'), true);
});

test('the sizes of a list left behind are dropped', () => {
  const sizes = withSizes(new Map(), ['a', 'b'], [known('a'), known('b')], round);
  assert.deepEqual([...listedSizes([folder('b'), folder('c')], sizes).keys()], ['b']);
});

/** Runs readSizes; `answers` are given in turn, an Error is thrown. */
async function run(folders, answers, activeFor = Infinity) {
  const asked = [], found = [];
  let waits = 0;
  await readSizes(folders, {
    ask: async (ids) => {
      asked.push(ids);
      const answer = answers.shift() ?? { sizes: ids.map((id) => known(id)), read: ids.length };
      if (answer instanceof Error) throw answer;
      return answer;
    },
    active: () => asked.length < activeFor,
    busy: (reason) => reason.message === 'busy',
    wait: async () => { waits += 1; },
    found: (read, sizes) => found.push([read, sizes.map(({ id }) => id)]),
  });
  return { asked, found, waits };
}

test('folders are asked for in groups', async () => {
  const many = Array.from({ length: SIZES_AT_ONCE + 1 }, (_, index) => `d${index}`);
  const { asked } = await run(many, []);
  assert.deepEqual(asked.map((group) => group.length), [SIZES_AT_ONCE, 1]);
});

test('an answer for fewer folders is continued from the next one', async () => {
  const { asked, found } = await run(['a', 'b', 'c'], [{ sizes: [known('a')], read: 1 }]);
  assert.deepEqual(asked, [['a', 'b', 'c'], ['b', 'c']]);
  assert.deepEqual(found, [[['a'], ['a']], [['b', 'c'], ['b', 'c']]]);
});

test('a rebuild is waited for without losing the sizes shown, another error leaves none', async () => {
  const waited = await run(['a'], [new Error('busy'), new Error('busy')]);
  assert.equal(waited.waits, 2);
  assert.deepEqual(waited.found, [[['a'], ['a']]]);
  assert.deepEqual((await run(['a'], [new Error('other')])).found, [[['a'], []]]);
});

test('an answer for a list no longer shown is dropped', async () => {
  const { asked, found } = await run(['a'], [], 1);
  assert.equal(asked.length, 1);
  assert.deepEqual(found, []);
});
