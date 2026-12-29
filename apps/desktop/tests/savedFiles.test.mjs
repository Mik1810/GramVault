import assert from 'node:assert/strict';
import test from 'node:test';
import { MAX_AT_ONCE, batches, byMonth, captionStem, choosable, filmLength, isOwnFolder, named, ownFolders, stamp, suggestedName, validName, withPage } from '../frontend/savedFiles.ts';
import { groupBlocks, groupShape, groupTop } from '../frontend/fileGroups.ts';

const words = { document: 'File', photo: 'Foto', video: 'Video', audio: 'Audio', voice: 'Vocale' };
const date = new Date(2026, 11, 29, 10, 30, 5).getTime() / 1000;
const file = (fields = {}) => ({
  message: 1, date, kind: 'document', size: 5, name: null, extension: '', title: null, performer: null, caption: null, imported: false, ...fields,
});
const whole = (fields) => { const { stem, extension } = suggestedName(file(fields), words); return stem + extension; };

test('a file keeps the name it was sent with', () => {
  assert.equal(whole({ name: 'Contratto v1.2.pdf' }), 'Contratto v1.2.pdf');
  assert.deepEqual(suggestedName(file({ name: 'backup.tar.gz' }), words), { stem: 'backup.tar', extension: '.gz' });
  assert.equal(whole({ name: 'README' }), 'README');
  assert.equal(whole({ name: '../a:b?.txt' }), '.._a_b_.txt');
});

test('one without a name says what it is and when it was sent', () => {
  assert.equal(stamp(date), '2026-12-29 10.30.05');
  assert.equal(whole({ kind: 'photo', extension: 'jpg' }), 'Foto 2026-12-29 10.30.05.jpg');
  assert.equal(whole({ kind: 'video_note', extension: 'mp4' }), 'Video 2026-12-29 10.30.05.mp4');
  assert.equal(whole({ kind: 'voice', extension: 'ogg' }), 'Vocale 2026-12-29 10.30.05.ogg');
  assert.equal(whole({}), 'File 2026-12-29 10.30.05');
  assert.equal(whole({ kind: 'audio', extension: 'mp3', title: 'Futura', performer: 'Lucio Dalla' }), 'Lucio Dalla - Futura.mp3');
  assert.equal(whole({ kind: 'audio', extension: 'mp3' }), 'Audio 2026-12-29 10.30.05.mp3');
});

test('names fit the limit of the archive', () => {
  const name = suggestedName(file({ name: `${'è'.repeat(300)}.pdf` }), words);
  assert.ok(validName(name));
  assert.equal(name.extension, '.pdf');
  assert.ok(!validName({ stem: 'è'.repeat(200), extension: '.pdf' }));
  for (const stem of ['', '  ', 'a/b', 'a:b']) assert.ok(!validName({ stem, extension: '.pdf' }), stem);
  assert.ok(!validName({ stem: 'a.', extension: '' }));
});

test('a caption gives a name only when it has one', () => {
  assert.equal(captionStem(file({ caption: 'Ricetta: lasagne\nper sei' }), '.jpg'), 'Ricetta_ lasagne');
  assert.equal(captionStem(file({ caption: 'Fine.' }), '.jpg'), 'Fine');
  assert.equal(captionStem(file({ caption: '👍' }), '.jpg'), null);
  assert.equal(captionStem(file(), '.jpg'), null);
});

test('only what is neither here nor on its way can be chosen', () => {
  const files = [1, 2, 3, 4].map((message) => file({ message, imported: message === 1 }));
  const items = new Map([[2, { state: 'waiting' }], [3, { state: 'failed' }]]);
  assert.deepEqual(choosable(files, items).map((one) => one.message), [3, 4]);
  assert.deepEqual(withPage(files, [file({ message: 4 }), file({ message: 5 })]).map((one) => one.message), [1, 2, 3, 4, 5]);
});

test('many files go in more than one command, from the newest', () => {
  const chosen = Array.from({ length: MAX_AT_ONCE + 1 }, (_, message) => ({ message }));
  const made = batches(chosen);
  assert.deepEqual(made.map((batch) => batch.length), [MAX_AT_ONCE, 1]);
  assert.equal(made[0][0].message, MAX_AT_ONCE);
  assert.deepEqual(batches([]), []);
});

test('the files are under their month, in the order given', () => {
  const at = (month, day) => file({ message: month * 100 + day, date: new Date(2026, month, day).getTime() / 1000 });
  const months = byMonth([at(11, 29), at(11, 1), at(10, 30)]);
  assert.deepEqual(months.map((month) => month.files.map(({ message }) => message)), [[1129, 1101], [1030]]);
  assert.equal(months[1].date.getMonth(), 10);
  assert.deepEqual(byMonth([]), []);
});

test('only the files in sight are drawn', () => {
  const list = (count, month) => Array.from({ length: count }, (_, at) => file({ message: month * 10000 - at, date: new Date(2026, month, 1).getTime() / 1000 }));
  const months = byMonth([...list(1000, 5), ...list(3, 4)]);
  const rows = { heading: 30, line: 50, columns: 1 };
  const [june, may] = groupBlocks(months, rows, 0, 500);
  assert.deepEqual([june.top, june.height, june.first, june.last, june.before], [0, 50030, 0, 14, 0]);
  assert.deepEqual([may.top, may.height, may.first, may.last], [50030, 180, 0, 0]);
  const scrolled = groupBlocks(months, rows, 25030, 500)[0];
  assert.deepEqual([scrolled.first, scrolled.last, scrolled.before], [496, 514, 24800]);
  const end = groupBlocks(months, rows, 49710, 500);
  assert.deepEqual([end[0].last, end[1].first, end[1].last], [1000, 0, 3]);
  assert.deepEqual([june.near, may.near, end[0].near, end[1].near], [true, false, true, true]);
  // In a grid the lines hold more than one, and the last may not be full.
  const [grid] = groupBlocks(months, { heading: 30, line: 100, columns: 3 }, 33000, 500);
  assert.deepEqual([grid.height, grid.first % 3, grid.last], [33430, 0, 1000]);
  assert.equal(groupTop(months, rows, (one) => one.message === 50000 - 999), 49950);
  assert.equal(groupTop(months, rows, (one) => one.message === 40000), 50030);
  assert.equal(groupTop(months, rows, (one) => one.message === 7), null);
});

test('a film says how long it is', () => {
  assert.deepEqual([5, 102, 3723].map(filmLength), ['0:05', '1:42', '1:02:03']);
});

test('rows and tiles grow with the text, and tiles share the width', () => {
  assert.deepEqual(groupShape(false, 850, 13), { heading: 39, line: 48, columns: 1 });
  assert.ok(groupShape(false, 850, 20).line > 48);
  assert.equal(groupShape(true, 850, 13).columns, 5);
  assert.equal(groupShape(true, 100, 13).columns, 1);
});

test('the folder of the Saved Messages is known by its name at the top', () => {
  assert.deepEqual(ownFolders('Saved Messages'), ['Saved Messages', 'Messaggi salvati']);
  assert.deepEqual(ownFolders('Messaggi salvati'), ['Messaggi salvati', 'Saved Messages']);
  const at = (name, parentId) => isOwnFolder({ name, parentId }, 'top');
  assert.deepEqual([at('Messaggi salvati', 'top'), at('saved messages', 'top')], [true, true]);
  // Not one inside another folder, nor another name, nor before the top is known.
  assert.deepEqual([at('Messaggi salvati', 'photos'), at('Foto', 'top'), at('Messaggi salvati', null)], [false, false, false]);
  assert.equal(isOwnFolder({ name: 'Messaggi salvati', parentId: 'top' }, undefined), false);
});

test('what came by itself gets a name the archive takes', () => {
  const files = [file({ message: 1, name: 'a.pdf' }), file({ message: 2, name: 'Fine.' }), file({ message: 3, kind: 'photo', extension: 'jpg' })];
  assert.deepEqual(named(files, words), [
    { message: 1, name: 'a.pdf', size: 5 },
    { message: 2, name: `File ${stamp(date)}`, size: 5 },
    { message: 3, name: `Foto ${stamp(date)}.jpg`, size: 5 },
  ]);
});
