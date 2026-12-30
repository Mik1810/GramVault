// Checks the GramVault .deb before it is published (#60):
//   node scripts/verify-deb.mjs <gramvault-*.deb> [--unpinned] [--secret-env <path-to-.env>]
// The control fields (name, version, architecture, dependencies), a closed
// list of files with their permissions, libtdjson.so against the pinned
// manifest, the glibc the binaries need, and with --secret-env the api_hash
// of that file searched in every packaged byte. Runs on Linux (dpkg-deb,
// objdump); reads the package only.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyCli } from './verify-cli.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const deb = args[0];
const unpinned = args.includes('--unpinned');
const secretAt = args.indexOf('--secret-env');
const secretEnv = secretAt >= 0 ? args[secretAt + 1] : null;
if (!deb || (secretAt >= 0 && !secretEnv)) {
  console.error('Usage: node scripts/verify-deb.mjs <gramvault-*.deb> [--unpinned] [--secret-env <path>]');
  process.exit(2);
}
const fail = (message) => { console.error(`verify-deb: ${message}`); process.exit(1); };
const run = (program, list) => execFileSync(program, list, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

// Oldest supported systems: Ubuntu 22.04 (glibc 2.35), Debian 12 (2.36).
const GLIBC_MAX = [2, 35];
const REQUIRED_DEPENDS = ['libwebkit2gtk-4.1-0', 'libgtk-3-0', 'libssl3 | libssl3t64', 'zlib1g', 'xdg-desktop-portal'];
const ICONS = ['32x32', '64x64', '128x128', '256x256@2', '512x512'].map((size) => `usr/share/icons/hicolor/${size}/apps/gramvault.png`);
const FILES = new Map([
  ['usr/bin/gramvault', '-rwxr-xr-x'],
  ['usr/bin/gramvault-cli', '-rwxr-xr-x'],
  ['usr/lib/gramvault/libtdjson.so', '-rw-r--r--'],
  ['usr/share/applications/GramVault.desktop', '-rw-r--r--'],
  ['usr/share/doc/gramvault/LICENSE.txt', '-rw-r--r--'],
  ['usr/share/doc/gramvault/THIRD_PARTY_NOTICES.txt', '-rw-r--r--'],
  ...ICONS.map((icon) => [icon, '-rw-r--r--']),
]);

// 1. Control fields.
const field = (name) => run('dpkg-deb', ['-f', deb, name]).trim();
const version = JSON.parse(readFileSync(join(root, 'apps/desktop/tauri.conf.json'), 'utf8')).version;
if (field('Package') !== 'gramvault') fail(`package name is ${field('Package')}, expected gramvault`);
if (field('Version') !== version) fail(`version ${field('Version')} differs from tauri.conf.json ${version}`);
if (field('Architecture') !== 'amd64') fail(`architecture ${field('Architecture')}, expected amd64`);
const depends = field('Depends').split(',').map((item) => item.trim());
if (new Set(depends).size !== depends.length) fail(`a dependency is listed twice: ${depends.join(', ')}`);
for (const item of REQUIRED_DEPENDS) if (!depends.includes(item)) fail(`dependency missing: ${item}`);

// 2. Exactly the expected files, with their permissions, owned by root.
const listing = run('dpkg-deb', ['-c', deb]).trim().split('\n').map((line) => line.split(/\s+/));
const found = new Map();
for (const [mode, owner, , , , path] of listing) {
  const name = path.replace(/^\.\//, '').replace(/\/$/, '');
  if (!name) continue;
  if (owner !== 'root/root') fail(`${name} is owned by ${owner}`);
  if (mode.startsWith('d')) continue;
  if (!FILES.has(name)) fail(`unexpected file in the package: ${name}`);
  if (mode !== FILES.get(name)) fail(`${name} has mode ${mode}, expected ${FILES.get(name)}`);
  found.set(name, mode);
}
for (const name of FILES.keys()) if (!found.has(name)) fail(`missing from the package: ${name}`);

// 3. The packaged bytes: libtdjson.so pinned, glibc, no development secret.
const work = mkdtempSync(join(tmpdir(), 'gramvault-deb-'));
try {
  run('dpkg-deb', ['-x', deb, work]);
  const library = readFileSync(join(work, 'usr/lib/gramvault/libtdjson.so'));
  let pinned = 'not checked (--unpinned)';
  if (!unpinned) {
    const manifestPath = join(root, 'native/artifacts.linux-x64.json');
    if (!existsSync(manifestPath)) fail('native/artifacts.linux-x64.json is not recorded');
    const file = JSON.parse(readFileSync(manifestPath, 'utf8')).files.find((entry) => entry.name === 'libtdjson.so');
    if (!file || library.length !== file.bytes || sha256(library) !== file.sha256) fail('libtdjson.so differs from the pinned manifest');
    pinned = 'matches native/artifacts.linux-x64.json';
  }
  const glibc = {};
  for (const name of ['usr/bin/gramvault', 'usr/bin/gramvault-cli', 'usr/lib/gramvault/libtdjson.so']) {
    const versions = [...run('objdump', ['-T', join(work, name)]).matchAll(/GLIBC_([0-9.]+)/g)]
      .map((match) => match[1].split('.').map(Number))
      .sort((a, b) => a[0] - b[0] || (a[1] ?? 0) - (b[1] ?? 0));
    const max = versions.at(-1) ?? [0, 0];
    glibc[name] = max.join('.');
    const tooNew = max[0] > GLIBC_MAX[0] || (max[0] === GLIBC_MAX[0] && (max[1] ?? 0) > GLIBC_MAX[1]);
    if (tooNew && !unpinned) fail(`${name} needs glibc ${max.join('.')}; supported systems start at ${GLIBC_MAX.join('.')}`);
  }
  const cli = verifyCli({ path: join(work, 'usr/bin/gramvault-cli'), version, fail });
  let secret = 'not checked';
  if (secretEnv) {
    const hash = /^\s*TELEGRAM_API_HASH\s*=\s*"?([0-9a-fA-F]{32})"?\s*$/m.exec(readFileSync(secretEnv, 'utf8'))?.[1];
    if (!hash) fail('no TELEGRAM_API_HASH in the secret env file');
    const needles = [hash.toLowerCase(), hash.toUpperCase()].map((text) => Buffer.from(text, 'ascii'));
    for (const name of FILES.keys()) {
      const bytes = readFileSync(join(work, name));
      if (needles.some((needle) => bytes.includes(needle))) fail(`the development api_hash is inside ${name}`);
    }
    secret = 'absent';
  }
  console.log(JSON.stringify({ status: 'ok', package: field('Package'), version, files: found.size, depends, libtdjson: pinned, glibc, cli, api_hash: secret }));
} finally {
  rmSync(work, { recursive: true, force: true });
}
