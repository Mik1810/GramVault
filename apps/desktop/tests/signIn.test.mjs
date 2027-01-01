import assert from 'node:assert/strict';
import test from 'node:test';
import { codeShown, notSent, numberLooksRight, questionState, SCAN, SIGN_IN, signInStep } from '../frontend/signIn.ts';

const phone = { state: 'Phone', connection: 'Ready' };
const scan = { state: SCAN, connection: 'Ready' };
const accepted = (now, id) => ({ ...now, waiting: { ...now.waiting, id } });
const result = (id, code) => ({ id, command: '', ok: !code, error: code ? { code } : null });
const step = (now, view, results = []) => signInStep(now, view, results);

/** The page with a code to scan, as it is most of the time. */
function withCode() {
  const first = step(SIGN_IN, phone);
  assert.equal(first.ask, 'code');
  return step(accepted(first.now, 1), scan, [result(1)]).now;
}

test('a code is asked for once, also while its state is on its way', () => {
  const { now, ask } = step(SIGN_IN, phone);
  assert.equal(ask, 'code');
  assert.equal(step(now, phone).ask, null, 'not accepted yet');
  const sent = accepted(now, 1);
  assert.equal(step(sent, phone).ask, null, 'no result yet');
  assert.equal(step(sent, phone, [result(1)]).ask, null, 'the state comes after the result');
  const shown = step(sent, scan, [result(1)]);
  assert.deepEqual(shown, { now: SIGN_IN, ask: null });
  assert.equal(step(shown.now, scan).now, shown.now, 'nothing changed: the same object');
});

test('a number given with a code there begins the session again, then goes', () => {
  let { now, ask } = step({ ...withCode(), number: '+390000000000' }, scan);
  assert.equal(ask, 'leave');
  now = accepted(now, 2);
  ({ now, ask } = step(now, scan, [result(2)]));
  assert.equal(ask, null, 'the old state is still shown');
  ({ now, ask } = step(now, { ...scan, state: 'Parameters' }, [result(2)]));
  assert.equal(ask, null);
  assert.equal(now.number, '+390000000000');
  ({ now, ask } = step(now, phone, [result(2)]));
  assert.equal(ask, 'number', 'and no new code meanwhile');
  now = accepted(now, 3);
  assert.equal(step(now, phone).ask, null);
  ({ now, ask } = step(now, { ...phone, state: 'Code' }, [result(3)]));
  assert.deepEqual([now, ask], [SIGN_IN, null]);
});

test('a number given while the code is asked for waits for it', () => {
  const asked = { ...accepted(step(SIGN_IN, phone).now, 1), number: '+390000000000' };
  assert.equal(step(asked, phone).ask, null);
  assert.equal(step(asked, scan).ask, 'leave');
  // No code came: the number can go at once.
  assert.equal(step(asked, phone, [result(1, 'offline')]).ask, 'number');
});

test('after a number refused the code comes back', () => {
  const sent = accepted(step({ ...SIGN_IN, number: '+390000000000' }, phone).now, 3);
  const { now, ask } = step(sent, phone, [result(3, 'telegram_refused')]);
  assert.equal(ask, 'code');
  assert.equal(now.number, null);
});

test('a code renewed at the same moment does not lose the number', () => {
  const left = accepted(step({ ...withCode(), number: '+390000000000' }, scan).now, 2);
  const again = step(left, scan, [result(2, 'auth_changed')]);
  assert.equal(again.ask, 'leave');
  assert.equal(again.now.number, '+390000000000');
  const offline = step(left, scan, [result(2, 'offline')]);
  assert.deepEqual([offline.ask, offline.now.number, offline.now.error.code], [null, null, 'offline']);
});

test('a code confirmed on the phone wins over a number', () => {
  const left = accepted(step({ ...withCode(), number: '+390000000000' }, scan).now, 2);
  assert.deepEqual(step(left, { ...scan, state: 'Password' }, [result(2, 'auth_not_asked')]), { now: SIGN_IN, ask: null });
});

test('a code that does not come is not asked for over and over', () => {
  const { now, ask } = step(accepted(step(SIGN_IN, phone).now, 1), phone, [result(1, 'telegram_refused')]);
  assert.equal(ask, null);
  assert.equal(codeShown(now, phone, null, false), 'failed');
  assert.equal(step({ ...now, failed: false }, phone).ask, 'code');
  const full = notSent(step(SIGN_IN, phone).now);
  assert.equal(step(full, phone).ask, null);
  assert.equal(notSent(step({ ...SIGN_IN, number: '+39' }, phone).now).number, null);
});

test('without a connection no code is asked for, and an old one is not shown', () => {
  for (const connection of ['WaitingForNetwork', 'Connecting']) {
    assert.equal(step(SIGN_IN, { ...phone, connection }).ask, null);
    assert.equal(codeShown(SIGN_IN, { ...scan, connection }, 'tg://login?token=a', true), 'offline');
    assert.equal(codeShown(SIGN_IN, { ...phone, connection }, null, false), 'loading', 'a session that begins is not offline yet');
  }
  assert.equal(codeShown(SIGN_IN, scan, 'tg://login?token=a', false), 'code');
  assert.equal(codeShown(SIGN_IN, phone, null, false), 'loading');
});

test('the code is on the page of the number', () => {
  assert.equal(questionState(SCAN), 'Phone');
  assert.equal(questionState('Code'), 'Code');
  for (const number of ['+390000000000', ' +3900000 ']) assert.ok(numberLooksRight(number), number);
  for (const number of ['', '39000000000', '+39', '+39 000 000', '+3900000000000000']) assert.ok(!numberLooksRight(number), number);
});
