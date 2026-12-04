// The Linux TDLib that a package ships (#60): .local/tdlib-linux/lib/libtdjson.so
// checked against the pinned manifest native/artifacts.linux-x64.json (size,
// SHA-256) and the glibc it needs. Used by prepare-deb.mjs and
// prepare-appimage.mjs. `unpinned` accepts a local TDLib build that is not the
// pinned one, for development packages only.
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

/** Oldest glibc of the supported systems: Debian 12 has 2.36, Ubuntu 22.04 2.35. */
export const GLIBC_MAX = [2, 35];

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/** True when a glibc version such as "2.38" is newer than the supported one. */
export function glibcTooNew(version) {
  const [major, minor = 0] = String(version ?? '0').split('.').map(Number);
  return major > GLIBC_MAX[0] || (major === GLIBC_MAX[0] && minor > GLIBC_MAX[1]);
}

/** Checks the library and returns its build manifest; calls `fail` when it may not ship. */
export function checkTdjson({ root, unpinned, fail, tool }) {
  const install = join(root, '.local/tdlib-linux');
  const library = join(install, 'lib/libtdjson.so');
  if (!existsSync(library)) fail('.local/tdlib-linux/lib/libtdjson.so is missing: run scripts/build-tdlib-linux.sh or restore the pinned build.');
  const built = JSON.parse(readFileSync(join(install, 'artifacts.linux-x64.json'), 'utf8'));
  const pinnedPath = join(root, 'native/artifacts.linux-x64.json');
  const pinned = existsSync(pinnedPath) ? JSON.parse(readFileSync(pinnedPath, 'utf8')) : null;
  const bytes = readFileSync(library);
  if (pinned) {
    const file = pinned.files.find((entry) => entry.name === 'libtdjson.so');
    const matches = file && bytes.length === file.bytes && sha256(bytes) === file.sha256;
    if (!matches && !unpinned) fail('libtdjson.so differs from native/artifacts.linux-x64.json');
  } else if (!unpinned) {
    fail('native/artifacts.linux-x64.json is not recorded yet: build TDLib in the release environment with --record, or pass --unpinned for a development package.');
  }
  if (glibcTooNew(built.glibc_max) && !unpinned) fail(`libtdjson.so needs glibc ${built.glibc_max}; supported systems start at ${GLIBC_MAX.join('.')}`);
  if (unpinned) console.warn(`${tool}: development package with an unpinned libtdjson.so (glibc ${built.glibc_max}, built on ${built.built_on})`);
  return { built, install, pinned: !!pinned && !unpinned };
}
