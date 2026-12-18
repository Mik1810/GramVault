import assert from 'node:assert/strict';
import test from 'node:test';
import { UPLOADING_NAMED, uploadingStrip } from '../frontend/uploadingStrip.ts';

const item = (n) => ({ id: `id-${n}`, name: `file-${n}.pdf`, bytes: null });

test('a few uploads are all named, oldest first', () => {
  const items = [item(1), item(2)];
  assert.deepEqual(uploadingStrip(items), { shown: items, more: 0 });
});

test('beyond the named rows the rest are only counted', () => {
  const items = Array.from({ length: 7 }, (_, n) => item(n));
  const strip = uploadingStrip(items);
  assert.equal(strip.shown.length, UPLOADING_NAMED);
  assert.equal(strip.shown[0].id, 'id-0');
  assert.equal(strip.more, 7 - UPLOADING_NAMED);
});

test('no upload means no strip', () => {
  assert.deepEqual(uploadingStrip([]), { shown: [], more: 0 });
  assert.deepEqual(uploadingStrip([item(1)], -1), { shown: [], more: 1 });
});
