/**
 * New versions (#82): the decisions behind the question asked once, the
 * check at launch and the notice. No network and no storage here: the
 * window reads GitHub's list of releases and the saved choice, and these
 * functions say what to show.
 */

/** The answer to the question, as saved on this PC: none until the user answers. */
export type UpdatesChoice = 'on' | 'off' | null;

/** The saved value as a choice; anything else means the question was never answered. */
export function parseChoice(saved: string | null): UpdatesChoice {
  return saved === 'on' || saved === 'off' ? saved : null;
}

type Version = [number, number, number];

/** "1.2.3" or "v1.2.3" as numbers; anything else is not a version. */
export function parseVersion(text: string): Version | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)$/.exec(text.trim());
  return match ? [Number(match[1]), Number(match[2]), Number(match[3])] : null;
}

function newer(a: Version, b: Version): boolean {
  for (let index = 0; index < 3; index += 1) if (a[index] !== b[index]) return a[index] > b[index];
  return false;
}

/** One release as GitHub lists it; only these fields are read. */
export type Release = { tag_name?: unknown; draft?: unknown; prerelease?: unknown };

/**
 * The newest published stable release above `current`, as "1.5.0", or null.
 * Drafts and pre-releases never count, nor tags that are not plain versions.
 */
export function newestRelease(releases: readonly Release[], current: string): string | null {
  const mine = parseVersion(current);
  if (!mine) return null;
  let best: Version | null = null;
  for (const release of releases) {
    if (release.draft === true || release.prerelease === true) continue;
    const version = typeof release.tag_name === 'string' ? parseVersion(release.tag_name) : null;
    if (version && newer(version, mine) && (!best || newer(version, best))) best = version;
  }
  return best ? best.join('.') : null;
}

/**
 * An update from the app, for the MSI and the AppImage: downloading, ready to
 * install, waiting for transfers to end, failed (`unverified` when a
 * signature did not hold), or put off until the next launch.
 */
export type Flow =
  | { phase: 'idle' }
  | { phase: 'downloading'; done: number; total: number | null }
  | { phase: 'ready' }
  | { phase: 'waiting' }
  | { phase: 'failed'; unverified: boolean }
  | { phase: 'later' };

/** What the corner of the explorer shows about new versions. */
export type UpdatesView =
  | { kind: 'none' }
  | { kind: 'ask' }
  | { kind: 'available'; version: string; install: boolean }
  | { kind: 'downloading'; version: string; done: number; total: number | null }
  | { kind: 'ready'; version: string }
  | { kind: 'waiting'; version: string }
  | { kind: 'failed'; version: string; unverified: boolean };

/**
 * The question until it is answered (unless put off for this launch), then,
 * with the check on, the newest version found until the user closes it.
 * A copy that updates itself (`selfUpdate`) offers to install it, and then
 * shows the update's progress.
 */
export function updatesView(state: {
  choice: UpdatesChoice; askLater: boolean; latest: string | null; dismissed: string | null;
  selfUpdate?: boolean; flow?: Flow;
}): UpdatesView {
  if (state.choice === null) return state.askLater ? { kind: 'none' } : { kind: 'ask' };
  if (state.choice !== 'on' || !state.latest || state.latest === state.dismissed) return { kind: 'none' };
  const version = state.latest;
  const flow = state.flow ?? { phase: 'idle' };
  switch (flow.phase) {
    case 'idle': return { kind: 'available', version, install: state.selfUpdate === true };
    case 'downloading': return { kind: 'downloading', version, done: flow.done, total: flow.total };
    case 'ready': return { kind: 'ready', version };
    case 'waiting': return { kind: 'waiting', version };
    case 'failed': return { kind: 'failed', version, unverified: flow.unverified };
    case 'later': return { kind: 'none' };
  }
}

/** The part of the session's status that says whether work is running. */
export type WorkStatus = {
  transfer?: unknown; rebuild?: unknown;
  snapshot?: { busy?: string | null; task?: string | null } | null;
};

/**
 * Something moving to or from Telegram, or a command still running: an
 * update waits for it to end (the same rule as the app's update_install).
 */
export function workRunning(status: WorkStatus | null | undefined): boolean {
  if (!status) return false;
  return status.transfer != null || status.rebuild != null || status.snapshot?.busy != null || status.snapshot?.task != null;
}

/** The share downloaded, 0 to 100, or null while the size is unknown. */
export function downloadPercent(done: number, total: number | null): number | null {
  if (!total || total <= 0) return null;
  return Math.max(0, Math.min(100, Math.round((done / total) * 100)));
}
