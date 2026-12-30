// Prepares what the Linux package ships besides the executable (#60):
//   1. checks .local/tdlib-linux/lib/libtdjson.so against the pinned manifest
//      native/artifacts.linux-x64.json (size, SHA-256) and the glibc it needs;
//   2. writes target/deb/THIRD_PARTY_NOTICES.txt for the Linux crates;
//   3. builds the command line program into target/cli (build-cli.mjs).
// Run from anywhere: node scripts/prepare-deb.mjs [--unpinned] (or GRAMVAULT_UNPINNED=1,
// as npm run desktop:deb passes no arguments). --unpinned
// accepts a local TDLib build that is not the pinned one, for development
// packages only: release packages always use the pinned library.
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkTdjson } from './linux-tdlib.mjs';
import { buildNotices } from './third-party-notices.mjs';
import { buildCli } from './build-cli.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const fail = (message) => { console.error(`prepare-deb: ${message}`); process.exit(1); };
const unpinned = process.argv.includes('--unpinned') || process.env.GRAMVAULT_UNPINNED === '1';

// 1. libtdjson.so: the pinned build, byte for byte.
const { built, install, pinned } = checkTdjson({ root, unpinned, fail, tool: 'prepare-deb' });

// 2. Notices. OpenSSL and zlib are system libraries the package depends on,
// not shipped in it.
const notices = buildNotices({
  root,
  fail,
  rustTarget: 'x86_64-unknown-linux-gnu',
  native: [[`TDLib (native library, commit ${built.tdlib_revision})`, join(install, 'licenses/TDLib.txt')]],
});
const target = join(root, 'target/deb');
mkdirSync(target, { recursive: true });
writeFileSync(join(target, 'THIRD_PARTY_NOTICES.txt'), notices.text);

// 3. The command line program.
buildCli(root);
console.log(JSON.stringify({ pinned, glibc: built.glibc_max, crates: notices.crates, npm: notices.npm,
  notices: 'target/deb/THIRD_PARTY_NOTICES.txt', crates_without_license_field: notices.cratesWithoutLicense }));
