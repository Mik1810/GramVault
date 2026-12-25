import assert from 'node:assert/strict';
import test from 'node:test';
import { pastesFiles } from '../frontend/pasteFiles.ts';

const key = (changes = {}) => ({
  key: 'v', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false,
  repeat: false, defaultPrevented: false, isComposing: false, dialogOpen: false,
  target: { tagName: 'BUTTON', isContentEditable: false }, ...changes,
});

test('Ctrl+V on the list or a button pastes files', () => {
  assert.equal(pastesFiles(key()), true);
  assert.equal(pastesFiles(key({ key: 'V' })), true);
  assert.equal(pastesFiles(key({ ctrlKey: false, metaKey: true })), true);
  assert.equal(pastesFiles(key({ target: { tagName: 'DIV', isContentEditable: false } })), true);
  assert.equal(pastesFiles(key({ target: null })), true);
});

test('in a text field Ctrl+V pastes text', () => {
  for (const tagName of ['INPUT', 'TEXTAREA', 'SELECT']) {
    assert.equal(pastesFiles(key({ target: { tagName, isContentEditable: false } })), false);
  }
  assert.equal(pastesFiles(key({ target: { tagName: 'DIV', isContentEditable: true } })), false);
});

test('other keys, modifiers and repeats do nothing', () => {
  assert.equal(pastesFiles(key({ key: 'c' })), false);
  assert.equal(pastesFiles(key({ ctrlKey: false })), false);
  assert.equal(pastesFiles(key({ shiftKey: true })), false);
  assert.equal(pastesFiles(key({ altKey: true })), false);
  assert.equal(pastesFiles(key({ repeat: true })), false);
  assert.equal(pastesFiles(key({ defaultPrevented: true })), false);
  assert.equal(pastesFiles(key({ isComposing: true })), false);
});

test('nothing is uploaded behind an open dialog', () => {
  assert.equal(pastesFiles(key({ dialogOpen: true })), false);
});
