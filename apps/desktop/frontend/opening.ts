/**
 * The saved archive opening at launch, apart from its drawing: whether it is
 * animated, when it covers the window, its pace and the PCs it is not for.
 */
const storageKey = 'gramvault.opening-animation';

/** On this PC, on unless turned off in Settings. */
export function openingAnimation(): boolean {
  try { return window.localStorage.getItem(storageKey) !== 'off'; } catch { return true; }
}

export function setOpeningAnimation(on: boolean) {
  try {
    if (on) window.localStorage.removeItem(storageKey);
    else window.localStorage.setItem(storageKey, 'off');
  } catch { /* stays on */ }
}

/**
 * Whether there is something to show is not known yet, the opening covers the
 * window, it gives way, it is over.
 */
export type OpeningPhase = 'unknown' | 'waiting' | 'leaving' | 'over';

/**
 * The next phase, once the start screen waits or has a page to show. There is
 * one opening for each launch, and none when a page is there from the start,
 * as in the first configuration.
 */
export function openingAfter(phase: OpeningPhase, waits: boolean): OpeningPhase {
  if (phase === 'unknown') return waits ? 'waiting' : 'over';
  return phase === 'waiting' && !waits ? 'leaving' : phase;
}

/** Seconds each look takes to give way (the same in styles.css). */
export const LEAVES = { silk: .5, plain: .18 };

/** Seconds until the silk has parted; the logo is made a little before. */
const MADE = 1.4;

/** The time of the drawing: faster at the start, so that a usual opening sees the logo made, then the clock's own. */
export function pace(seconds: number): number {
  const part = Math.min(1, seconds / MADE);
  return seconds + .55 * part * (2 - part);
}

/**
 * After ten frames, whether they came at fewer than twenty a second; after
 * three, whether they took over 0.8 seconds, or a very slow PC would hardly
 * get to ten. One long pause among them is not enough.
 */
export function tooSlow(frames: number, milliseconds: number): boolean {
  return frames === 10 && milliseconds > 450 || frames >= 3 && frames < 10 && milliseconds > 800;
}

/**
 * Whether the processor stands in for a graphics card: it would slow down the
 * opening itself. WebKitGTK hides the name (always "Apple GPU"): on Linux only
 * `tooSlow` tells.
 */
export function drawnByProcessor(renderer: string): boolean {
  return /swiftshader|llvmpipe|softpipe|basic render|software/i.test(renderer);
}
