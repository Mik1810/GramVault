import assert from 'node:assert/strict';
import test from 'node:test';
import { newestRelease, parseChoice, parseVersion, updatesView } from '../frontend/updates.ts';

test('versions are read with or without the v, nothing else is a version', () => {
  assert.deepEqual(parseVersion('1.4.2'), [1, 4, 2]);
  assert.deepEqual(parseVersion('v10.0.11'), [10, 0, 11]);
  assert.equal(parseVersion('1.4'), null);
  assert.equal(parseVersion('v1.5.0-beta.1'), null);
  assert.equal(parseVersion('latest'), null);
});

test('the newest stable release above this one is offered', () => {
  const releases = [
    { tag_name: 'v1.4.2' },
    { tag_name: 'v1.5.0' },
    { tag_name: 'v1.10.0' },
    { tag_name: 'v1.4.10' },
  ];
  assert.equal(newestRelease(releases, '1.4.2'), '1.10.0');
  assert.equal(newestRelease(releases, '1.10.0'), null);
  assert.equal(newestRelease(releases, '2.0.0'), null);
});

test('drafts, pre-releases and odd tags never count', () => {
  const releases = [
    { tag_name: 'v1.6.0', draft: true },
    { tag_name: 'v1.7.0', prerelease: true },
    { tag_name: 'v1.8.0-rc.1' },
    { tag_name: 42 },
    {},
    { tag_name: 'v1.5.0' },
  ];
  assert.equal(newestRelease(releases, '1.4.2'), '1.5.0');
  assert.equal(newestRelease([], '1.4.2'), null);
  assert.equal(newestRelease(releases, 'dev'), null);
});

test('only on and off are saved answers', () => {
  assert.equal(parseChoice('on'), 'on');
  assert.equal(parseChoice('off'), 'off');
  assert.equal(parseChoice(null), null);
  assert.equal(parseChoice('yes'), null);
});

test('the question comes first, until it is answered or put off for this launch', () => {
  assert.deepEqual(updatesView({ choice: null, askLater: false, latest: null, dismissed: null }), { kind: 'ask' });
  assert.deepEqual(updatesView({ choice: null, askLater: true, latest: null, dismissed: null }), { kind: 'none' });
  // No check runs before the answer, so a version found earlier does not matter.
  assert.deepEqual(updatesView({ choice: null, askLater: false, latest: '1.5.0', dismissed: null }), { kind: 'ask' });
});

test('with the check on, a new version shows until it is closed', () => {
  assert.deepEqual(updatesView({ choice: 'on', askLater: false, latest: '1.5.0', dismissed: null }), { kind: 'available', version: '1.5.0' });
  assert.deepEqual(updatesView({ choice: 'on', askLater: false, latest: '1.5.0', dismissed: '1.5.0' }), { kind: 'none' });
  // Closing one version does not hide the next.
  assert.deepEqual(updatesView({ choice: 'on', askLater: false, latest: '1.6.0', dismissed: '1.5.0' }), { kind: 'available', version: '1.6.0' });
  assert.deepEqual(updatesView({ choice: 'on', askLater: false, latest: null, dismissed: null }), { kind: 'none' });
});

test('with the check off nothing shows', () => {
  assert.deepEqual(updatesView({ choice: 'off', askLater: false, latest: '1.5.0', dismissed: null }), { kind: 'none' });
});
