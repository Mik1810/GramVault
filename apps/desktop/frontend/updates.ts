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

/** What the corner of the explorer shows about new versions. */
export type UpdatesView =
  | { kind: 'none' }
  | { kind: 'ask' }
  | { kind: 'available'; version: string };

/**
 * The question until it is answered (unless put off for this launch), then,
 * with the check on, the newest version found until the user closes it.
 */
export function updatesView(state: { choice: UpdatesChoice; askLater: boolean; latest: string | null; dismissed: string | null }): UpdatesView {
  if (state.choice === null) return state.askLater ? { kind: 'none' } : { kind: 'ask' };
  if (state.choice === 'on' && state.latest && state.latest !== state.dismissed) return { kind: 'available', version: state.latest };
  return { kind: 'none' };
}
