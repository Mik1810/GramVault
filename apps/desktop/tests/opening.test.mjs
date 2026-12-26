import assert from 'node:assert/strict';
import test from 'node:test';
import { drawnByProcessor, openingAfter, openingAnimation, pace, setOpeningAnimation, tooSlow } from '../frontend/opening.ts';

test('the animation is on until it is turned off, and can be turned on again', () => {
  const saved = new Map();
  globalThis.window = {
    localStorage: { getItem: (key) => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value), removeItem: (key) => saved.delete(key) },
  };
  try {
    assert.equal(openingAnimation(), true);
    setOpeningAnimation(false);
    assert.equal(openingAnimation(), false);
    setOpeningAnimation(true);
    assert.equal(openingAnimation(), true);
    assert.equal(saved.size, 0);
  } finally {
    delete globalThis.window;
  }
  // Without a storage it stays on.
  assert.equal(openingAnimation(), true);
});

test('the opening covers a wait at launch and gives way once there is something to show', () => {
  assert.equal(openingAfter('unknown', true), 'waiting');
  assert.equal(openingAfter('waiting', true), 'waiting');
  assert.equal(openingAfter('waiting', false), 'leaving');
});

test('a page there from the start, as in the first configuration, has no opening', () => {
  assert.equal(openingAfter('unknown', false), 'over');
});

test('there is one opening for each launch: a later wait does not bring it back', () => {
  for (const phase of ['leaving', 'over']) {
    for (const waits of [true, false]) assert.equal(openingAfter(phase, waits), phase);
  }
});

test('the drawing starts faster than the clock and then keeps its pace, without a jolt', () => {
  assert.equal(pace(0), 0);
  for (let time = 0; time < 3; time += .01) {
    const step = pace(time + .01) - pace(time);
    assert.ok(step > .0099 && step < .0181, `at ${time}: ${step}`);
  }
  // The silk has parted (1.95 in the drawing) after 1.4 seconds.
  assert.ok(Math.abs(pace(1.4) - 1.95) < 1e-9);
  assert.ok(Math.abs(pace(10) - 10.55) < 1e-9);
});

test('a slow card is told from one long pause', () => {
  // Sixty frames a second, one of them 300 ms late.
  assert.equal(tooSlow(10, 9 * 17 + 283), false);
  // Ten frames a second.
  assert.equal(tooSlow(10, 900), true);
  // Between twenty and ten a second, judged once, at the tenth frame.
  assert.equal(tooSlow(9, 780), false);
  assert.equal(tooSlow(11, 1000), false);
  // One frame a second hardly gets to ten: three are enough.
  assert.equal(tooSlow(2, 1000), false);
  assert.equal(tooSlow(3, 2000), true);
  // One pause of 700 ms among the first ones.
  assert.equal(tooSlow(3, 17 + 700), false);
});

test('a processor standing in for a graphics card is recognised', () => {
  for (const renderer of [
    'ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)',
    'ANGLE (Microsoft, Microsoft Basic Render Driver (0x0000008C) Direct3D11 vs_5_0 ps_5_0, D3D11)',
    'llvmpipe (LLVM 17.0.6, 256 bits)',
  ]) assert.equal(drawnByProcessor(renderer), true, renderer);
  for (const renderer of [
    'ANGLE (Intel, Intel(R) Graphics (0x0000A7AB) Direct3D11 vs_5_0 ps_5_0, D3D11)',
    'ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 (0x00002504) Direct3D11 vs_5_0 ps_5_0, D3D11)',
    'Mesa Intel(R) UHD Graphics 620 (KBL GT2)',
  ]) assert.equal(drawnByProcessor(renderer), false, renderer);
});
