import assert from 'node:assert/strict';
import test from 'node:test';
import { exportStopped, readExport } from '../frontend/exportResult.ts';

test('an export whose files all match is complete', () => {
  const result = readExport({ complete: true, ok: 5, failed: 0, files: 3, unsound: 0, unsound_names: [], folders: 0, folder_names: [] });
  assert.deepEqual(result, { complete: true, files: 3, unsound: 0, folders: 0, names: [] });
});

test('a missing folder is not counted among its missing files', () => {
  const result = readExport({ complete: false, files: 1, unsound: 1, unsound_names: ['Docs/a.txt'], folders: 1, folder_names: ['Docs'] });
  assert.deepEqual(result, { complete: false, files: 1, unsound: 1, folders: 1, names: ['Docs/a.txt'] });
});

test('a folder is named when only folders are missing', () => {
  const result = readExport({ complete: false, files: 2, unsound: 0, unsound_names: [], folders: 1, folder_names: ['Empty'] });
  assert.deepEqual(result, { complete: false, files: 2, unsound: 0, folders: 1, names: ['Empty'] });
});

test('only the first names are kept, the count stays whole', () => {
  const result = readExport({ complete: false, files: 0, unsound: 40, unsound_names: ['1', '2', '3', '4', '5'] });
  assert.equal(result.unsound, 40);
  assert.deepEqual(result.names, ['1', '2', '3']);
});

test('a result that does not say complete is never taken for one', () => {
  assert.equal(readExport(null).complete, false);
  assert.equal(readExport({ files: 3 }).complete, false);
  assert.equal(readExport({ complete: true, unsound: 1 }).complete, false);
  assert.equal(readExport({ complete: true, folders: 1 }).complete, false);
});

test('an export stopped or put off is not one that failed', () => {
  assert.equal(exportStopped({ cancelled: true }), 'cancelled');
  assert.equal(exportStopped({ interrupted: true }), 'interrupted');
  assert.equal(exportStopped({ complete: false, unsound: 2 }), null);
  assert.equal(exportStopped(null), null);
});
