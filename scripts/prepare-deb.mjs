// Prepares what the Linux package ships besides the executable (#60):
//   1. checks .local/tdlib-linux/lib/libtdjson.so against the pinned manifest
//      native/artifacts.linux-x64.json (size, SHA-256) and the glibc it needs;
//   2. writes target/deb/THIRD_PARTY_NOTICES.txt for the Linux crates.
// Run from anywhere: node scripts/prepare-deb.mjs [--unpinned] (or GRAMVAULT_UNPINNED=1,
// as npm run desktop:deb passes no arguments). --unpinned
// accepts a local TDLib build that is not the pinned one, for development
// packages only: release packages always use the pinned library.
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { buildNotices } from './third-party-notices.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const fail = (message) => { console.error(`prepare-deb: ${message}`); process.exit(1); };
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const unpinned = process.argv.includes('--unpinned') || process.env.GRAMVAULT_UNPINNED === '1';

/** Oldest glibc of the supported systems: Debian 12 has 2.36, Ubuntu 22.04 2.35. */
const GLIBC_MAX = [2, 35];

// 1. libtdjson.so: the pinned build, byte for byte.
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
const glibc = (built.glibc_max ?? '0').split('.').map(Number);
const tooNew = glibc[0] > GLIBC_MAX[0] || (glibc[0] === GLIBC_MAX[0] && glibc[1] > GLIBC_MAX[1]);
if (tooNew && !unpinned) fail(`libtdjson.so needs glibc ${built.glibc_max}; supported systems start at ${GLIBC_MAX.join('.')}`);
if (unpinned) console.warn(`prepare-deb: development package with an unpinned libtdjson.so (glibc ${built.glibc_max}, built on ${built.built_on})`);

// 2. Notices. OpenSSL and zlib are system libraries the package depends on,
// not shipped in it.
const notices = buildNotices({
  root,
  fail,
  rustTarget: 'x86_64-unknown-linux-gnu',
  native: [[`TDLib (libreria nativa, commit ${built.tdlib_revision})`, join(install, 'licenses/TDLib.txt')]],
});
const target = join(root, 'target/deb');
mkdirSync(target, { recursive: true });
writeFileSync(join(target, 'THIRD_PARTY_NOTICES.txt'), notices.text);
console.log(JSON.stringify({ pinned: !!pinned && !unpinned, glibc: built.glibc_max, crates: notices.crates, npm: notices.npm,
  notices: 'target/deb/THIRD_PARTY_NOTICES.txt', crates_without_license_field: notices.cratesWithoutLicense }));
