import { Loader2, QrCode, WifiOff } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { encode } from 'uqr';
import { rich, useI18n } from './i18n';
import type { Command, Live } from './live';
import { codeShown, disconnected, notSent, OFFLINE_AFTER, SIGN_IN, signInStep, type Ask, type SignIn } from './signIn';

export type SignInFlow = { now: SignIn; submit: (number: string) => void; retry: () => void };

/** Keeps a code on the page while nobody signs in, and sends the number given instead. */
export function useSignIn(live: Live, active: boolean): SignInFlow {
  const [now, setNow] = useState(SIGN_IN);
  // Read and written between two renders too: no command goes twice.
  const latest = useRef(now);
  const change = useCallback((next: SignIn) => { latest.current = next; setNow(next); }, []);
  const { results, send } = live;
  const snapshot = live.status?.running ? live.status.snapshot : null;
  const { state, connection, generation } = snapshot ?? {};

  useEffect(() => {
    if (latest.current.failed) change({ ...latest.current, failed: false });
  }, [connection, change]);

  useEffect(() => {
    if (!active || state === undefined || connection === undefined || generation === undefined) {
      if (latest.current !== SIGN_IN) change(SIGN_IN);
      return;
    }
    const { now: next, ask } = signInStep(latest.current, { state, connection }, results);
    if (next !== latest.current) change(next);
    if (!ask) return;
    const commands: Record<Ask, () => Command> = {
      code: () => ({ command: 'sign_in_qr', generation }),
      leave: () => ({ command: 'sign_in_phone', generation }),
      number: () => ({ command: 'answer', generation, value: next.number }),
    };
    const waiting = next.waiting;
    void send(commands[ask](), (id) => {
      if (latest.current.waiting === waiting) change({ ...latest.current, waiting: { ask, id } });
    }).then((sent) => { if (!sent && latest.current.waiting === waiting) change(notSent(latest.current)); });
  }, [active, state, connection, generation, results, send, now, change]);

  const submit = useCallback((number: string) => change({ ...latest.current, number, error: null }), [change]);
  const retry = useCallback(() => change({ ...latest.current, failed: false }), [change]);
  return { now, submit, retry };
}

/** Dark on white with a margin, whatever the theme: some phones read no other. */
function Code({ link }: { link: string }) {
  const { t } = useI18n();
  const { size, path } = useMemo(() => {
    const code = encode(link, { ecc: 'M', border: 4 });
    return { size: code.size, path: code.data.flatMap((row, y) => row.map((dark, x) => dark ? `M${x} ${y}h1v1h-1z` : '')).join('') };
  }, [link]);
  return <svg className="qr-code" viewBox={`0 0 ${size} ${size}`} role="img" aria-label={t('signIn.qr.label')} shapeRendering="crispEdges">
    <rect width={size} height={size} fill="#fff" /><path d={path} fill="#000" />
  </svg>;
}

/** The number on the left, the code against the right edge. */
export function SignInPage({ live, flow, children }: { live: Live; flow: SignInFlow; children: ReactNode }) {
  const { t } = useI18n();
  const snapshot = live.status!.snapshot!;
  const missing = disconnected(snapshot.connection);
  const [late, setLate] = useState(false);
  useEffect(() => {
    setLate(false);
    if (!missing) return;
    const timer = window.setTimeout(() => setLate(true), OFFLINE_AFTER);
    return () => window.clearTimeout(timer);
  }, [missing]);
  const shown = codeShown(flow.now, snapshot, snapshot.qr, late);
  return <div className="sign-in">
    <div className="sign-in-number">{children}</div>
    <figure className={flow.now.number ? 'sign-in-code off' : 'sign-in-code'}>
      {shown === 'code' ? <Code link={snapshot.qr!} /> : <div className="qr-code qr-empty" role="status">
        {shown === 'loading' && <><Loader2 aria-hidden="true" className="qr-loading" /><span>{t('signIn.qr.loading')}</span></>}
        {shown === 'offline' && <><WifiOff aria-hidden="true" /><span>{t('signIn.qr.offline')}</span></>}
        {shown === 'failed' && <><QrCode aria-hidden="true" /><span>{t('signIn.qr.failed')}</span>
          <button type="button" className="action" onClick={flow.retry}>{t('signIn.retry')}</button></>}
      </div>}
      <figcaption>{rich('signIn.qr.how', { path: <strong>{t('signIn.qr.path')}</strong> })}</figcaption>
    </figure>
  </div>;
}
