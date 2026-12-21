import assert from 'node:assert/strict';
import test from 'node:test';
import { downloadPercent, newestRelease, parseChoice, parseVersion, updatesView, workRunning } from '../frontend/updates.ts';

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
  assert.deepEqual(updatesView({ choice: 'on', askLater: false, latest: '1.5.0', dismissed: null }), { kind: 'available', version: '1.5.0', install: false });
  assert.deepEqual(updatesView({ choice: 'on', askLater: false, latest: '1.5.0', dismissed: '1.5.0' }), { kind: 'none' });
  // Closing one version does not hide the next.
  assert.deepEqual(updatesView({ choice: 'on', askLater: false, latest: '1.6.0', dismissed: '1.5.0' }), { kind: 'available', version: '1.6.0', install: false });
  assert.deepEqual(updatesView({ choice: 'on', askLater: false, latest: null, dismissed: null }), { kind: 'none' });
});

test('with the check off nothing shows', () => {
  assert.deepEqual(updatesView({ choice: 'off', askLater: false, latest: '1.5.0', dismissed: null }), { kind: 'none' });
  assert.deepEqual(updatesView({ choice: 'off', askLater: false, latest: '1.5.0', dismissed: null, selfUpdate: true, flow: { phase: 'ready' } }), { kind: 'none' });
});

const on = { choice: 'on', askLater: false, latest: '1.5.0', dismissed: null };

test('a copy that updates itself offers to install; the others open the download page', () => {
  assert.deepEqual(updatesView({ ...on, selfUpdate: true }), { kind: 'available', version: '1.5.0', install: true });
  assert.deepEqual(updatesView({ ...on, selfUpdate: false }), { kind: 'available', version: '1.5.0', install: false });
  assert.deepEqual(updatesView(on), { kind: 'available', version: '1.5.0', install: false });
});

test('the update shows each step, and later hides it until the next launch', () => {
  const view = (flow) => updatesView({ ...on, selfUpdate: true, flow });
  assert.deepEqual(view({ phase: 'downloading', done: 10, total: 40 }), { kind: 'downloading', version: '1.5.0', done: 10, total: 40 });
  assert.deepEqual(view({ phase: 'ready' }), { kind: 'ready', version: '1.5.0' });
  assert.deepEqual(view({ phase: 'waiting' }), { kind: 'waiting', version: '1.5.0' });
  assert.deepEqual(view({ phase: 'failed', unverified: true }), { kind: 'failed', version: '1.5.0', unverified: true });
  assert.deepEqual(view({ phase: 'later' }), { kind: 'none' });
});

test('transfers, rebuilds and running commands hold the install back', () => {
  assert.equal(workRunning(null), false);
  assert.equal(workRunning({ transfer: null, snapshot: { busy: null, task: null } }), false);
  assert.equal(workRunning({ transfer: { direction: 'upload' } }), true);
  assert.equal(workRunning({ rebuild: { phase: 'scan' } }), true);
  assert.equal(workRunning({ snapshot: { busy: 'upload', task: null } }), true);
  assert.equal(workRunning({ snapshot: { busy: null, task: 'download' } }), true);
});

test('the share downloaded stays between 0 and 100, unknown without a size', () => {
  assert.equal(downloadPercent(12, 24), 50);
  assert.equal(downloadPercent(30, 24), 100);
  assert.equal(downloadPercent(5, null), null);
  assert.equal(downloadPercent(5, 0), null);
});
