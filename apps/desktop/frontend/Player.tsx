// The player in the Details pane (#117): a film or a piece of music read from
// the channel while it plays. It can fill the window. The bytes come through
// the window's own protocol, or on Linux from a server of the app on this PC;
// the session opens and closes the file.
import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { Download, Loader2, Maximize2, Minimize2, Music, Pause, Play, RotateCw, Volume2, VolumeX } from 'lucide-react';
import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent } from 'react';
import { t } from './i18n';
import { errorText, toUserError } from './i18n/errors';
import { clock, decoderMissing, decoderText, jumpArrived, jumpMissed, jumpsGetLost, loadedUntil, playsOn, startAfresh } from './media';
import { isWindows, packagedAs } from './platform';

type Props = {
  vault: string; node: string; name: string; kind: 'video' | 'audio';
  /** The picture of a film, until its first moment arrives. */
  poster?: string;
  /** Starts it: there as long as it has not started, and nothing of the file is read. */
  begin?: () => void;
  download?: () => void;
  /** The file cannot be read any more: back to how it was before it started. */
  close: () => void;
};

/** How long the controls stay over a film once the pointer rests. */
const CONTROLS_MS = 2500;
/**
 * WebKitGTK writes the whole film to /var/tmp, readable once decrypted, when
 * it is told to play before its source is there: only the metadata are asked
 * for, and it starts when they have come.
 */
const start = isWindows ? { autoPlay: true } : { preload: 'metadata' };
/** How long a jump may take to be ready, and then to play. */
const JUMP_MS = { ready: 8000, plays: 1500 };
/** An arrow key moves by this many seconds. */
const STEP = 5;
const VOLUME = 'gramvault.volume';

/** The session may be too busy to take it at once; the file must not stay open. */
async function closeStream(token: string) {
  for (let tries = 0; tries < 10; tries += 1) {
    try { await invoke('stream_close', { token }); return; } catch (reason) {
      if (toUserError(reason).code !== 'busy_retry') return;
      await new Promise((done) => { window.setTimeout(done, 500); });
    }
  }
}

function savedVolume(): number {
  try {
    const saved = Number(window.localStorage.getItem(VOLUME) ?? '1');
    return saved >= 0 && saved <= 1 ? saved : 1;
  } catch { return 1; }
}

export function Player({ vault, node, name, kind, poster, begin, download, close }: Props) {
  const still = !!begin;
  const group = useRef<HTMLDivElement>(null);
  const media = useRef<HTMLVideoElement & HTMLAudioElement>(null);
  /** The window is in the notification area: nothing starts there. */
  const hidden = useRef(false);
  const token = useRef<string | null>(null);
  const [source, setSource] = useState<string>();
  const [attempt, setAttempt] = useState(0);
  /** How many times it went on in a new element. */
  const [round, setRound] = useState(0);
  /** Where to go on from after a new attempt. */
  const resume = useRef(0);
  const [problem, setProblem] = useState<{ text: string; retry: boolean } | null>(null);
  const [playing, setPlaying] = useState(false);
  const [waiting, setWaiting] = useState(!still);
  /** The moment of the film at which it began to wait. */
  const waitingSince = useRef(0);
  const [time, setTime] = useState(0);
  const [length, setLength] = useState(0);
  const [loaded, setLoaded] = useState(0);
  /** The place under the pointer while it drags the bar. */
  const [dragged, setDragged] = useState<number | null>(null);
  const [volume, setVolume] = useState(savedVolume);
  const [muted, setMuted] = useState(() => savedVolume() === 0);
  const [full, setFull] = useState(false);
  const [shown, setShown] = useState(true);
  const hide = useRef<number | undefined>(undefined);
  /** The last jump, until it is seen to have got there (`jumpsGetLost`). */
  const jump = useRef<{ to: number; tries: number } | null>(null);
  const look = useRef<number | undefined>(undefined);
  /** The moments of the last picture shown since the last jump, and of the earliest of all. */
  const pictures = useRef({ last: NaN, first: Infinity });
  /** The later picture that jumps near the start find, once one has (`jumpMissed`). */
  const found = useRef(NaN);
  /** Where the film is getting to without a jump, fast and unheard, and whether it plays on from there. */
  const [reaching, setReaching] = useState<{ to: number; play: boolean } | null>(null);

  useEffect(() => {
    if (still) return;
    let alive = true;
    let opened: string | null = null;
    setProblem(null);
    setWaiting(true);
    invoke<{ token: string; url?: string }>('stream_open', { vaultId: vault, node }).then((answer) => {
      opened = answer.token;
      if (!alive) { void closeStream(opened); return; }
      token.current = opened;
      setSource(answer.url ?? convertFileSrc(opened, 'gvstream'));
    }, (reason: unknown) => {
      if (!alive) return;
      const error = toUserError(reason);
      setProblem(error.code === 'unexpected' ? { text: t('player.notHere'), retry: false } : { text: errorText(error), retry: true });
    });
    return () => {
      alive = false;
      token.current = null;
      setSource(undefined);
      if (opened) void closeStream(opened);
    };
  }, [vault, node, attempt, still]);

  useEffect(() => { if (media.current) { media.current.volume = volume; media.current.muted = muted || !!reaching; } }, [volume, muted, source, round, reaching]);

  useEffect(() => {
    const film = media.current;
    if (!isWindows || kind !== 'video' || !source || !film) return;
    let next = 0;
    const seen = (_: number, { mediaTime }: VideoFrameCallbackMetadata) => {
      pictures.current.last = mediaTime;
      pictures.current.first = Math.min(pictures.current.first, mediaTime);
      next = film.requestVideoFrameCallback(seen);
    };
    next = film.requestVideoFrameCallback(seen);
    return () => film.cancelVideoFrameCallback(next);
  }, [kind, source, round]);

  useEffect(() => {
    const element = media.current;
    if (!reaching || !element) return;
    void element.play().catch(() => undefined);
    const timer = window.setInterval(() => {
      const left = reaching.to - element.currentTime;
      if (left > 0 && !element.ended) { element.playbackRate = left > 1 ? 16 : 4; return; }
      element.playbackRate = 1;
      if (!reaching.play) element.pause();
      setPlaying(reaching.play);
      setTime(element.currentTime);
      setReaching(null);
    }, 20);
    return () => { window.clearInterval(timer); element.playbackRate = 1; };
  }, [reaching, round]);

  // The window went to the notification area.
  useEffect(() => {
    const pause = () => { hidden.current = true; media.current?.pause(); setReaching((now) => now && { ...now, play: false }); };
    // What was getting somewhere goes on, to stop there.
    const back = () => { hidden.current = false; setReaching((now) => now && { ...now }); };
    window.addEventListener('gramvault-hidden', pause);
    window.addEventListener('focus', back);
    return () => { window.removeEventListener('gramvault-hidden', pause); window.removeEventListener('focus', back); };
  }, []);

  // What started it may be gone: the keys work from here at once.
  useEffect(() => { if (!still && !group.current?.contains(document.activeElement)) group.current?.focus({ preventScroll: true }); }, [still]);

  /** Says what went wrong and lets the file go: others may be waiting for it. */
  const stop = (text: string, retry: boolean) => {
    const at = token.current;
    token.current = null;
    resume.current = reaching?.to || media.current?.currentTime || resume.current;
    setReaching(null);
    if (at) void closeStream(at);
    setSource(undefined);
    setFull(false);
    setProblem({ text, retry });
  };
  const heard = useRef<(reason: string) => boolean>(() => false);
  heard.current = (reason) => {
    if (reason === 'revoked') close();
    else if (reason === 'mismatch') stop(t('player.mismatch'), false);
    else return false;
    return true;
  };
  // With every byte already here the element asks for nothing more, and would
  // not learn that they are not the archive's.
  useEffect(() => {
    if (!source) return;
    const timer = window.setInterval(() => {
      const at = token.current;
      if (at) invoke<string | null>('stream_problem', { token: at }).then((reason) => { if (reason && token.current === at) heard.current(reason); }, () => undefined);
    }, 3000);
    return () => window.clearInterval(timer);
  }, [source]);

  useEffect(() => {
    if (!full) return;
    const leave = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || document.querySelector('.dialog-backdrop')) return;
      event.preventDefault();
      event.stopPropagation();
      setFull(false);
    };
    window.addEventListener('keydown', leave, true);
    // What the player covers is out of reach of the keyboard too.
    const covered = [...document.querySelectorAll<HTMLElement>('.app-shell > *')].filter((item) => !item.contains(group.current) && !item.inert);
    covered.forEach((item) => { item.inert = true; });
    group.current?.focus({ preventScroll: true });
    return () => { window.removeEventListener('keydown', leave, true); covered.forEach((item) => { item.inert = false; }); };
  }, [full]);

  const wake = () => {
    setShown(true);
    window.clearTimeout(hide.current);
    hide.current = window.setTimeout(() => setShown(false), CONTROLS_MS);
  };
  useEffect(() => { wake(); return () => window.clearTimeout(hide.current); }, [full, playing]);

  /** Goes on in a new element. */
  const afresh = (element: HTMLMediaElement, from: number) => {
    element.removeAttribute('src');
    element.load();
    resume.current = from;
    waitingSince.current = from;
    setTime(from);
    setWaiting(true);
    setRound((count) => count + 1);
  };
  /** The same, when the present one must not be used again. */
  const again = (element: HTMLMediaElement, to: number) => {
    const from = startAfresh(isWindows, element.ended, to, length);
    if (from === null) return false;
    jump.current = from && jumpsGetLost(isWindows, name) ? { to: from, tries: 0 } : null;
    afresh(element, from);
    return true;
  };
  /** Looks, after a while, whether the last jump got there. */
  const lookAfterJump = (after: number) => {
    window.clearTimeout(look.current);
    const element = media.current;
    if (!element || !jump.current) return;
    const before = element.currentTime;
    look.current = window.setTimeout(() => {
      const last = jump.current;
      // Paused, it is looked at once it plays again.
      if (!last || media.current !== element || (element.paused && !element.ended)) return;
      if (last.tries >= 3 || jumpArrived(element, before, last.to)) { jump.current = null; return; }
      last.tries += 1;
      afresh(element, last.to);
    }, after);
  };
  useEffect(() => () => window.clearTimeout(look.current), []);
  /** Gets to `to` without a jump: from here, or from the start in a new element. */
  const reach = (element: HTMLMediaElement, to: number, play: boolean) => {
    if (element.currentTime >= to) afresh(element, 0);
    setReaching({ to, play });
  };
  /** Looks whether the jump missed, two frames later: what it found has been shown by then. */
  const lookAtPicture = () => {
    const film = media.current;
    if (!film) return;
    requestAnimationFrame(() => requestAnimationFrame(() => {
      const { last, first } = pictures.current;
      if (media.current !== film || film.seeking || !jumpMissed(last, first, film.currentTime)) return;
      found.current = last;
      reach(film, film.currentTime, !film.paused);
    }));
  };
  const toggle = () => {
    if (begin) { begin(); return; }
    const element = media.current;
    if (reaching) { setReaching({ ...reaching, play: !reaching.play }); return; }
    // Not before the source is there: it starts by itself then.
    if (!element || !element.readyState) return;
    if (again(element, length)) return;
    if (element.paused) void element.play().catch(() => undefined); else element.pause();
  };
  const seek = (to: number) => {
    const element = media.current;
    if (!element || !length) return;
    if (element.ended && to >= length) return;
    if (again(element, to)) return;
    const place = Math.min(Math.max(to, 0), length);
    const play = reaching ? reaching.play : !element.paused;
    if (jumpMissed(found.current, pictures.current.first, place)) {
      // A key held down asks for the start over and over.
      const past = element.currentTime - place;
      if (reaching || past < 0 || past > 0.25) reach(element, place, play);
      return;
    }
    if (reaching) { setReaching(null); if (!play) element.pause(); }
    element.currentTime = place;
    setTime(place);
    if (!jumpsGetLost(isWindows, name)) return;
    jump.current = { to: place, tries: 0 };
    lookAfterJump(JUMP_MS.ready);
  };
  const louder = (value: number) => {
    setVolume(value);
    setMuted(value === 0);
    try { window.localStorage.setItem(VOLUME, String(value)); } catch { /* kept for this file */ }
  };
  const failed = () => {
    const at = token.current;
    if (!at) return;
    // Code 3: the bytes came and could not be decoded.
    const decoding = media.current?.error?.code === 3;
    invoke<string | null>('stream_problem', { token: at }).then((reason) => {
      if (token.current !== at || (reason && heard.current(reason))) return;
      if (reason !== null && !decoding) { stop(t('player.failed'), true); return; }
      // An MKV says nothing of what it holds: most often what an MP4 does.
      const element = document.createElement('video');
      if (isWindows || kind === 'audio' || !decoderMissing('.mp4', (type) => element.canPlayType(type))) stop(t('player.format'), false);
      else void packagedAs().then((from) => { if (token.current === at) stop(t(decoderText(from)), false); });
    }, () => stop(t('player.failed'), true));
  };
  const sound = () => {
    if (muted && volume === 0) louder(0.5); else setMuted((value) => !value);
  };
  /** Where it is, or will be in a moment. */
  const now = reaching ? reaching.to : time;
  const keys = (event: KeyboardEvent) => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const target = event.target as HTMLElement;
    const bar = target.classList.contains('player-seek');
    if (event.key === ' ' && target.tagName !== 'BUTTON') toggle();
    else if ((event.key === 'ArrowLeft' || event.key === 'ArrowRight') && (bar || target.tagName !== 'INPUT')) seek(now + (event.key === 'ArrowLeft' ? -STEP : STEP));
    else if (bar && event.key === 'Home') seek(0);
    else if (bar && event.key === 'End') seek(length - STEP);
    else if (bar && (event.key === 'PageUp' || event.key === 'ArrowUp')) seek(now + STEP * 6);
    else if (bar && (event.key === 'PageDown' || event.key === 'ArrowDown')) seek(now - STEP * 6);
    else return;
    event.preventDefault();
    event.stopPropagation();
    wake();
  };

  if (problem) {
    return <div className="player-note" role="alert">
      <span>{problem.text}
        {problem.retry && <button className="action" onClick={() => setAttempt((count) => count + 1)}><RotateCw aria-hidden="true" />{t('player.retry')}</button>}</span>
    </div>;
  }

  const at = dragged ?? now;
  const arriving = waiting || !!reaching;
  const plays = reaching ? reaching.play : playing;
  const part = (seconds: number) => `${length ? Math.min(100, seconds / length * 100) : 0}%`;
  const calm = kind === 'video' && plays && !arriving && !shown && dragged === null;
  const events = {
    onLoadedMetadata: () => {
      const element = media.current!;
      setLength(Number.isFinite(element.duration) ? element.duration : 0);
      if (resume.current) { element.currentTime = resume.current; resume.current = 0; }
      if (!isWindows && !hidden.current) void element.play().catch(() => undefined);
    },
    onDurationChange: () => setLength(Number.isFinite(media.current!.duration) ? media.current!.duration : 0),
    onTimeUpdate: () => {
      const { currentTime, buffered, seeking } = media.current!;
      setTime(currentTime);
      setLoaded(loadedUntil(buffered, currentTime));
      if (!seeking && playsOn(waitingSince.current, currentTime)) setWaiting(false);
    },
    onProgress: () => setLoaded(loadedUntil(media.current!.buffered, media.current!.currentTime)),
    onPlay: () => { if (hidden.current) media.current!.pause(); else { setPlaying(true); lookAfterJump(media.current!.seeking ? JUMP_MS.ready : JUMP_MS.plays); } },
    onPause: () => setPlaying(false),
    onWaiting: () => { waitingSince.current = media.current!.currentTime; setWaiting(true); },
    onSeeking: () => { pictures.current.last = NaN; waitingSince.current = media.current!.currentTime; setWaiting(true); },
    onSeeked: () => { setWaiting(false); lookAtPicture(); lookAfterJump(JUMP_MS.plays); },
    onPlaying: () => setWaiting(false),
    onCanPlay: () => setWaiting(false),
    onError: failed,
  };
  return <div className={`player ${kind}${full ? ' full' : ''}${calm ? ' calm' : ''}${reaching ? ' reaching' : ''}`} role="group" aria-label={t('player.label', { name })}
    ref={group} tabIndex={-1} onKeyDown={keys} onPointerMove={wake} onFocus={wake}>
    {full && <header>
      <strong>{name}</strong>
      {download && <button className="action" onClick={download}><Download aria-hidden="true" />{t('explorer.download')}</button>}
      <button className="action" onClick={() => setFull(false)}><Minimize2 aria-hidden="true" />{t('player.restore')}</button>
    </header>}
    <div className="player-screen">
      {kind === 'video'
        ? <video key={`${source}#${round}`} ref={media} src={source} poster={round ? undefined : poster} {...start} playsInline disablePictureInPicture onClick={toggle} onDoubleClick={() => setFull((value) => !value)} {...events} />
        : <><Music aria-hidden="true" /><audio key={`${source}#${round}`} ref={media} src={source} {...start} {...events} /></>}
      {arriving && <div className="player-waiting" role="status"><Loader2 aria-hidden="true" /><span>{t('player.arriving')}</span></div>}
    </div>
    <div className="player-bar" style={{ '--at': part(at), '--loaded': part(Math.max(loaded, at)) } as CSSProperties}>
      <input className="player-seek" type="range" min={0} max={length || 1} step={0.1} value={Math.min(at, length || 1)} disabled={!length}
        aria-label={t('player.position')} aria-valuetext={`${clock(at)} / ${clock(length)}`}
        onChange={(event) => setDragged(Number(event.target.value))}
        onPointerUp={() => { if (dragged !== null) { seek(dragged); setDragged(null); } }}
        onBlur={() => setDragged(null)} />
      <div className="player-buttons">
        <button aria-label={t(plays ? 'player.pause' : 'player.play')} data-tip={t(plays ? 'player.pause' : 'player.play')} onClick={toggle}>{plays ? <Pause aria-hidden="true" /> : <Play aria-hidden="true" />}</button>
        <span className="player-clock">{clock(at)}{length > 0 && ` / ${clock(length)}`}</span>
        <div className="player-loudness">
          <button aria-label={t(muted ? 'player.unmute' : 'player.mute')} data-tip={t(muted ? 'player.unmute' : 'player.mute')} onClick={sound}>{muted ? <VolumeX aria-hidden="true" /> : <Volume2 aria-hidden="true" />}</button>
          <input className="player-volume" type="range" min={0} max={1} step={0.05} value={muted ? 0 : volume} aria-label={t('player.volume')} onChange={(event) => louder(Number(event.target.value))} />
        </div>
        {kind === 'video' && <button aria-label={t(full ? 'player.restore' : 'player.maximize')} data-tip={t(full ? 'player.restore' : 'player.maximize')} onClick={() => setFull((value) => !value)}>
          {full ? <Minimize2 aria-hidden="true" /> : <Maximize2 aria-hidden="true" />}</button>}
      </div>
    </div>
  </div>;
}
