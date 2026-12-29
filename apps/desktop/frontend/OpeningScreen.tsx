import { ChevronDown, ChevronRight, Globe, HardDrive, Loader2 } from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import icon from '../icons/icon.png';
import { useI18n } from './i18n';
import type { Live } from './live';
import { LEAVES } from './opening';
import { drawSilk, readLogo } from './openingSilk';
import { Menu } from './Overflow';
import { useKeyringWait } from './Setup';

/** Animations turned off in the system, or a contrast theme: the plain look, whatever the setting. */
const calm = window.matchMedia('(prefers-reduced-motion: reduce), (forced-colors: active)').matches;

/** Milliseconds before it says what is going on, and before it offers a way out. */
const WORDS = 2500;
export const HELP = 5000;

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

/** The saved proxy cannot be read: Telegram does not start, or it could connect without it. */
export function proxyUnread(live: Live): boolean {
  return !live.status?.running && live.status?.problem?.code === 'proxy_not_saved';
}

/** In the corner of a wait that lasts: a small menu, or the proxy at once when it is what stops the opening. */
export function OpeningHelp({ unread, offline, proxy }: { unread: boolean; offline: () => void; proxy?: () => void }) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const close = useCallback((focus: boolean) => {
    setOpen(false);
    if (focus) anchor.current?.focus();
  }, []);
  if (unread) return <div className="opening-help">
    <button type="button" onClick={proxy}><span role="alert">{t('proxy.unread')}</span><ChevronRight aria-hidden="true" /></button>
  </div>;
  const entry = (run: () => void) => () => { close(true); run(); };
  return <div className="opening-help">
    <button ref={anchor} type="button" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}><span role="status">{t('archive.openingLonger')}</span><ChevronDown aria-hidden="true" /></button>
    {open && <Menu className="opening-menu" label={t('archive.openingLonger')} close={close}>
      <button type="button" role="menuitem" onClick={entry(offline)}><HardDrive aria-hidden="true" />{t('archive.openingOffline')}</button>
      {proxy && <button type="button" role="menuitem" onClick={entry(proxy)}><Globe aria-hidden="true" />{t('proxy.use')}</button>}
    </Menu>}
  </div>;
}

/** The plain look as a page of its own: a wait outside the setup, such as another archive opening. Without a `text` nothing is going on. */
export function WaitScreen({ text, children, help }: { text?: string; children?: ReactNode; help?: ReactNode }) {
  return <main className="opening plain">
    <Middle logo={icon} spinner={!!text}>{text && <p role="status">{text}</p>}{children}</Middle>
    {help}
  </main>;
}

/**
 * What covers the window at launch while the saved archive opens. It makes
 * nobody wait: once `ready` it gives way from wherever it has got to, then
 * says it is `gone`. Without a graphics card to draw it, or with one too
 * slow, the animation turns into the plain look.
 */
export function Opening({ live, animated, ready, offline, proxy, gone }: { live: Live; animated: boolean; ready: boolean; offline: () => void; proxy?: () => void; gone: () => void }) {
  const { t } = useI18n();
  const canvas = useRef<HTMLCanvasElement>(null);
  const left = useRef<number | null>(null);
  const [plain, setPlain] = useState(!animated || calm);
  const [made, setMade] = useState<{ picture: string; halo: string }>();
  const [waited, setWaited] = useState(0);
  const keyring = useKeyringWait(live);
  const unread = proxyUnread(live);

  // A usual opening needs no words, a longer one says what is going on.
  // Nothing more is said once it gives way, and it starts over with the proxy.
  useEffect(() => {
    if (ready) return;
    setWaited(0);
    const timers = [WORDS, HELP].map((time) => window.setTimeout(() => setWaited(time), time));
    return () => timers.forEach((timer) => window.clearTimeout(timer));
  }, [ready, unread]);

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
    <Middle logo={plain ? icon : made?.picture} halo={plain ? undefined : made?.halo} spinner={plain && !(unread && waited >= HELP)}>
      <p role="status">{!unread && (waited >= WORDS || calm || keyring) && <span>{keyring ? t('signIn.keyring') : t('archive.opening')}</span>}</p>
    </Middle>
    {waited >= HELP && <OpeningHelp unread={unread} offline={offline} proxy={proxy} />}
  </div>;
}
