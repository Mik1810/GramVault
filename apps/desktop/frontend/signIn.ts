// The sign-in page shows a QR code, and the phone number behind a link (#144).
// TDLib takes one or the other: while a code waits to be scanned, a number
// needs the session to begin again. What to send next is decided here.
import type { UserError } from './i18n/errors';

export type Ask = 'code' | 'leave' | 'number';
/** The command sent and not over yet; `id` is null until it is accepted. */
type Waiting = { ask: Ask; id: number | null };
export type SignIn = {
  /** The number to send, from the click until Telegram answers. */
  number: string | null;
  waiting: Waiting | null;
  /** The code could not be had: asked for again by the user, or when the connection changes. */
  failed: boolean;
  /** Why the number could not be sent. */
  error: UserError | null;
};
export type SignInView = { state: string; connection: string };
type Result = { id: number; command: string; ok: boolean; error: UserError | null };

export const SIGN_IN: SignIn = { number: null, waiting: null, failed: false, error: null };
export const SCAN = 'OtherDeviceConfirmation';

/** The question the user sees: the number or the code, either signs in. */
export function questionState(state: string): string {
  return state === SCAN ? 'Phone' : state;
}

/** What Telegram could take as a number, before the session begins again for it. */
export function numberLooksRight(number: string): boolean {
  return /^\+\d{7,15}$/.test(number.trim());
}

/** How long a connection can be missing before the page says so: every session begins without one. */
export const OFFLINE_AFTER = 5000;

export const disconnected = (connection: string) => connection === 'WaitingForNetwork' || connection === 'Connecting';
const over: Record<Ask, (state: string) => boolean> = {
  code: (state) => state !== 'Phone',
  leave: (state) => state !== SCAN,
  number: (state) => state !== 'Phone',
};

/** A session that ends or begins: the next question is on its way. */
export const passing = ['Parameters', 'LoggingOut', 'Closing', 'Closed'];

/** Takes what arrived into account. The same object when nothing changed. */
function settle(now: SignIn, view: SignInView, results: readonly Result[]): SignIn {
  if (passing.includes(view.state)) return now;
  // The code was confirmed, or the number accepted.
  if (view.state !== 'Phone' && view.state !== SCAN) return now.number || now.waiting || now.failed || now.error ? SIGN_IN : now;
  const { waiting } = now;
  if (!waiting) return now;
  if (over[waiting.ask](view.state)) return { ...now, waiting: null, failed: false };
  const result = waiting.id === null ? undefined : results.find((item) => item.id === waiting.id);
  // Once done, the state that follows is still on its way.
  if (!result || result.ok) return now;
  if (waiting.ask === 'code') return { ...now, waiting: null, failed: true };
  // The code was renewed just then: once more, for the new one.
  if (waiting.ask === 'leave' && result.error?.code === 'auth_changed') return { ...now, waiting: null };
  // A number refused is told from its own result.
  return { ...now, waiting: null, number: null, error: waiting.ask === 'leave' ? result.error : null };
}

/** What to send now, if anything. */
export function signInStep(before: SignIn, view: SignInView, results: readonly Result[]): { now: SignIn; ask: Ask | null } {
  const now = settle(before, view, results);
  let ask: Ask | null = null;
  if (!now.waiting && !passing.includes(view.state)) {
    if (view.state === SCAN && now.number) ask = 'leave';
    if (view.state === 'Phone') ask = now.number ? 'number' : now.failed || disconnected(view.connection) ? null : 'code';
  }
  return ask ? { now: { ...now, waiting: { ask, id: null } }, ask } : { now, ask };
}

/** The command was not taken: nothing is on its way. */
export function notSent(now: SignIn): SignIn {
  return now.waiting?.ask === 'code' ? { ...now, waiting: null, failed: true } : { ...now, waiting: null, number: null };
}

/** What is in the place of the code; `late` once the connection has been missing for `OFFLINE_AFTER`. */
export function codeShown(now: SignIn, view: SignInView, link: string | null | undefined, late: boolean): 'code' | 'offline' | 'failed' | 'loading' {
  if (disconnected(view.connection)) return late ? 'offline' : 'loading';
  if (view.state === SCAN && link) return 'code';
  return now.failed ? 'failed' : 'loading';
}
