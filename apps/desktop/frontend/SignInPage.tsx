import { Loader2, QrCode, WifiOff } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { encode } from 'uqr';
import { useI18n } from './i18n';
import type { Command, Live, Snapshot } from './live';
import { codeShown, notSent, SIGN_IN, signInStep, type Ask, type SignIn } from './signIn';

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
  return <svg className="setup-qr" viewBox={`0 0 ${size} ${size}`} role="img" aria-label={t('signIn.qr.label')} shapeRendering="crispEdges">
    <rect width={size} height={size} fill="#fff" /><path d={path} fill="#000" />
  </svg>;
}

/** The code to scan, or what there is in its place. `late`: the connection has been missing for a while. */
export function CodeBox({ snapshot, flow, late }: { snapshot: Snapshot | null; flow: SignInFlow; late: boolean }) {
  const { t } = useI18n();
  const shown = snapshot ? codeShown(flow.now, snapshot, snapshot.qr, late) : 'loading';
  if (shown === 'code') return <Code link={snapshot!.qr!} />;
  return <div className="setup-qr setup-qr-box" role="status">
    {shown === 'loading' && <><Loader2 aria-hidden="true" className="button-spinner" /><span>{t('signIn.qr.loading')}</span></>}
    {shown === 'offline' && <><WifiOff aria-hidden="true" /><span>{t('signIn.qr.offline')}</span></>}
    {shown === 'failed' && <><QrCode aria-hidden="true" /><span>{t('signIn.qr.failed')}</span>
      <button type="button" className="action" onClick={flow.retry}>{t('signIn.retry')}</button></>}
  </div>;
}
