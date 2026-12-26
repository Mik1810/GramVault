import { Loader2 } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import icon from '../icons/icon.png';
import { useI18n } from './i18n';
import type { Live } from './live';
import { LEAVES } from './opening';
import { drawSilk, readLogo } from './openingSilk';
import { useKeyringWait } from './Setup';

/** Animations turned off in the system, or a contrast theme: the plain look, whatever the setting. */
const calm = window.matchMedia('(prefers-reduced-motion: reduce), (forced-colors: active)').matches;

/** Milliseconds before it says what is going on, and before it offers the saved catalogs. */
const WORDS = 1500;
const OFFLINE = 5000;

/** The logo, which keeps its place, and what is going on under it. */
function Middle({ logo, halo, spinner, children }: { logo?: string; halo?: string; spinner: boolean; children: ReactNode }) {
  return <>
    <div className="opening-logo">
      {halo && <img className="opening-halo" src={halo} alt="" />}
      {logo && <img src={logo} alt="GramVault" />}
    </div>
    <div className="opening-below">{spinner && <Loader2 aria-hidden="true" />}{children}</div>
  </>;
}

/** The plain look as a page of its own: a wait outside the setup, such as another archive opening. */
export function WaitScreen({ text, children }: { text: string; children?: ReactNode }) {
  return <main className="opening plain">
    <Middle logo={icon} spinner><p role="status">{text}</p>{children}</Middle>
  </main>;
}

/**
 * What covers the window at launch while the saved archive opens. It makes
 * nobody wait: once `ready` it gives way from wherever it has got to, then
 * says it is `gone`. Without a graphics card to draw it, or with one too
 * slow, the animation turns into the plain look.
 */
export function Opening({ live, animated, ready, offline, gone }: { live: Live; animated: boolean; ready: boolean; offline: () => void; gone: () => void }) {
  const { t } = useI18n();
  const canvas = useRef<HTMLCanvasElement>(null);
  const left = useRef<number | null>(null);
  const [plain, setPlain] = useState(!animated || calm);
  const [made, setMade] = useState<{ picture: string; halo: string }>();
  const [waited, setWaited] = useState(0);
  const keyring = useKeyringWait(live);

  // A usual opening needs no words, a longer one says what is going on.
  // Nothing more is said once it gives way.
  useEffect(() => {
    if (ready) return;
    const timers = [WORDS, OFFLINE].map((time) => window.setTimeout(() => setWaited(time), time));
    return () => timers.forEach((timer) => window.clearTimeout(timer));
  }, [ready]);

  useEffect(() => {
    const place = canvas.current;
    if (plain || !place) return;
    let active = true;
    let stop: (() => void) | null = null;
    const giveUp = () => { if (active) setPlain(true); };
    place.addEventListener('webglcontextlost', giveUp);
    void readLogo().then(({ picture, halo, points }) => {
      if (!active) return;
      stop = drawSilk(place, points, left, giveUp);
      if (stop) setMade({ picture, halo });
      else giveUp();
    }).catch(giveUp);
    return () => {
      active = false;
      place.removeEventListener('webglcontextlost', giveUp);
      stop?.();
    };
  }, [plain]);

  useEffect(() => {
    if (!ready) return;
    left.current ??= performance.now();
    const timer = window.setTimeout(gone, (plain ? LEAVES.plain : LEAVES.silk) * 1000);
    return () => window.clearTimeout(timer);
  }, [ready, plain, gone]);

  return <div className={`opening cover ${plain ? 'plain' : 'silk'}${ready ? ' leaving' : ''}`}>
    {!plain && <canvas ref={canvas} aria-hidden="true" />}
    <Middle logo={plain ? icon : made?.picture} halo={plain ? undefined : made?.halo} spinner={plain}>
      <p role="status">{(waited >= WORDS || calm || keyring) && <span>{keyring ? t('signIn.keyring') : t('archive.opening')}</span>}</p>
      {waited >= OFFLINE && <p className="opening-longer">{t('archive.openingLonger')} <button className="link-button" onClick={offline}>{t('archive.openingOffline')}</button></p>}
    </Middle>
  </div>;
}
