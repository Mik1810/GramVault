import assert from 'node:assert/strict';
import test from 'node:test';
import { TEXT_SIZES, parseTextSize, rootFontSize } from '../frontend/textSize.ts';

test('the standard size is the 13 px the window always had', () => {
  assert.equal(rootFontSize(13), '81.25%');
  assert.equal(parseTextSize(null).px, 13);
});

test('a saved size is read back, anything else is standard', () => {
  assert.equal(parseTextSize('large').px, 15);
  assert.equal(parseTextSize('larger').px, 17);
  assert.equal(parseTextSize('huge').id, 'standard');
  assert.equal(parseTextSize('').id, 'standard');
});

test('the sizes grow in order, and the root size follows', () => {
  for (let index = 1; index < TEXT_SIZES.length; index += 1) {
    assert.ok(TEXT_SIZES[index].px > TEXT_SIZES[index - 1].px);
  }
  assert.equal(rootFontSize(16), '100%');
  assert.equal(rootFontSize(12), '75%');
});
