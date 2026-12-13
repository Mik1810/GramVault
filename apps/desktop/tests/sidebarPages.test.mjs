import assert from 'node:assert/strict';
import test from 'node:test';
import { quietReload, readSidebarPages } from '../frontend/sidebarPages.ts';

const children = Array.from({ length: 230 }, (_, index) => ({
  id: String(index), parentId: 'root', name: `Folder ${index}`, kind: 'folder',
}));

test('a sidebar branch loads 230 folders using only its own cursor', async () => {
  const calls = [];
  const read = async (parent, cursor) => {
    calls.push([parent, cursor]);
    return cursor === null
      ? { entries: children.slice(0, 200), next: 'folders-2' }
      : { entries: children.slice(200), next: null };
  };
  const signal = new AbortController().signal;
  const first = await readSidebarPages(read, 'root', 1, signal);
  const second = await readSidebarPages(read, 'root', 2, signal, first);
  assert.deepEqual(calls, [['root', null], ['root', 'folders-2']]);
  assert.deepEqual(second, { entries: children, pages: 2, next: null });
  assert.equal(first.entries.length, 200);
});

test('refresh reads the already visible depth from scratch', async () => {
  const renamed = { ...children[0], name: 'Renamed folder' };
  const read = async (_, cursor) => cursor === null
    ? { entries: children.slice(1, 201), next: 'new-page' }
    : { entries: [...children.slice(201), renamed], next: null };
  const refreshed = await readSidebarPages(read, 'root', 2, new AbortController().signal);
  assert.equal(refreshed.entries.length, 230);
  assert.equal(refreshed.entries.at(-1), renamed);
  assert.equal(refreshed.entries.filter((entry) => entry.id === renamed.id).length, 1);
});

test('an aborted branch discards the delayed page and does not request another', async () => {
  const controller = new AbortController();
  let release;
  let calls = 0;
  const result = readSidebarPages(() => {
    calls++;
    return new Promise((resolve) => { release = resolve; });
  }, 'root', 2, controller.signal);
  controller.abort();
  release({ entries: children.slice(0, 200), next: 'old-page' });
  await assert.rejects(result, { name: 'AbortError' });
  assert.equal(calls, 1);
});

test('a new generation of a branch already shown reloads without a loading row', () => {
  const read = () => {};
  const other = () => {};
  assert.equal(quietReload(null, read, 1), false, 'first load');
  assert.equal(quietReload({ read, generation: 1 }, read, 2), true, 'an edit was confirmed');
  assert.equal(quietReload({ read, generation: 2 }, read, 2), false, 'more pages of the same generation');
  assert.equal(quietReload({ read: other, generation: 1 }, read, 2), false, 'another archive');
});