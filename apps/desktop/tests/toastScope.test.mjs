import assert from 'node:assert/strict';
import test from 'node:test';
import { inScope, nextScope, shownOutcome } from '../frontend/toastScope.ts';

const A = 'aaaaaaaa-0000-4000-8000-000000000001';
const B = 'bbbbbbbb-0000-4000-8000-000000000002';
const shown = new Set(['create_folder', 'startup_check', 'channel_recheck']);

test('a channel check is shown only while its archive is open', () => {
  const check = { id: 4, command: 'startup_check', result: { vault_id: A, read_only: 'EventFork' } };
  assert.equal(inScope(check, { vault: A, since: 10 }), true, 'its own archive, even before the cutoff');
  assert.equal(inScope(check, { vault: B, since: -1 }), false);
  assert.equal(inScope(check, { vault: null, since: -1 }), false);
});

test('switching archives never brings back a notice of the previous one', () => {
  // Newest first: the read-only check of A, then a folder created in A.
  const before = [
    { id: 2, command: 'startup_check', result: { vault_id: A, read_only: 'EventFork' } },
    { id: 1, command: 'create_folder', result: { node_id: 'x' } },
  ];
  let scope = nextScope(null, A, []);
  assert.equal(shownOutcome(before, shown, scope)?.id, 2);
  // B opens: neither the check nor the older folder of A is shown.
  scope = nextScope(scope, B, before);
  assert.deepEqual(scope, { vault: B, since: 2 });
  assert.equal(shownOutcome(before, shown, scope), undefined);
  // The startup check of B is shown, even if it arrived with the switch.
  const after = [{ id: 3, command: 'startup_check', result: { vault_id: B, read_only: null } }, ...before];
  assert.equal(shownOutcome(after, shown, nextScope(scope, B, after))?.id, 3);
  // Later edits in B are shown as before.
  const edit = [{ id: 5, command: 'create_folder', result: {} }, ...after];
  assert.equal(shownOutcome(edit, shown, scope)?.id, 5);
});

test('the same archive keeps its scope and other commands are ignored', () => {
  const scope = nextScope(null, A, [{ id: 7, command: 'x', result: null }]);
  assert.equal(nextScope(scope, A, [{ id: 9, command: 'x', result: null }]), scope);
  assert.equal(shownOutcome([{ id: 9, command: 'list_channels', result: null }], shown, scope), undefined);
});

test('an outcome that ended while no page showed the notices is shown afterwards', () => {
  // The window keeps the scope: a page opened later must not start a new one.
  const opened = nextScope(null, A, [{ id: 1, command: 'create_folder', result: null }]);
  const results = [{ id: 2, command: 'create_folder', result: null }, { id: 1, command: 'create_folder', result: null }];
  assert.equal(shownOutcome(results, shown, nextScope(opened, A, results))?.id, 2);
  // What the page did before: a scope of its own, for which all is old.
  assert.equal(shownOutcome(results, shown, nextScope(null, A, results)), undefined);
});
