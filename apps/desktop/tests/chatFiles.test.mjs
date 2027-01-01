import assert from 'node:assert/strict';
import test from 'node:test';
import { chatsNamed, rowsInSight, wantedFiles } from '../frontend/chatFiles.ts';
import { chatFolder } from '../frontend/savedFiles.ts';

const chat = (title) => ({ chat_id: 1, title, kind: 'group', protected: false, color: 0, photo: null });

test('a period counts back from now, and all has no start', () => {
  const now = 2_000_000_000_500;
  assert.deepEqual(wantedFiles('all', 'any', now), { kinds: 'all', since: null });
  assert.deepEqual(wantedFiles('documents', 'week', now), { kinds: 'documents', since: 2_000_000_000 - 7 * 86_400 });
});

test('a chat is found by any words of its name, without accents', () => {
  const chats = [chat('Coro del giovedì'), chat('Foto delle vacanze'), chat('')];
  const found = (text) => chatsNamed(chats, text).map(({ title }) => title);
  assert.deepEqual(found('GIOVEDI coro'), ['Coro del giovedì']);
  assert.deepEqual(found('  '), ['Coro del giovedì', 'Foto delle vacanze', '']);
  assert.deepEqual(found('foto coro'), []);
});

test('the folder has the name of the chat, as the archive and Windows take it', () => {
  assert.equal(chatFolder('Algoritmi 2026/27', 'Chat'), 'Algoritmi 2026_27');
  assert.equal(chatFolder(' Ci vediamo... ', 'Chat'), 'Ci vediamo');
  assert.equal(chatFolder('', 'Chat'), 'Chat');
  assert.equal(chatFolder('...', 'Chat'), 'Chat');
  assert.ok(new TextEncoder().encode(chatFolder('è'.repeat(400), 'Chat')).length <= 255);
});

test('only the rows in sight are drawn, with a few around', () => {
  assert.deepEqual(rowsInSight(1000, 50, 0, 500), [0, 14]);
  assert.deepEqual(rowsInSight(1000, 50, 5000, 500), [96, 114]);
  assert.deepEqual(rowsInSight(3, 50, 0, 500), [0, 3]);
  assert.deepEqual(rowsInSight(0, 50, 900, 500), [0, 0]);
});
