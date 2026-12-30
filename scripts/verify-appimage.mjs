// Checks the GramVault AppImage before it is published (#60):
//   node scripts/verify-appimage.mjs <gramvault-*.AppImage> [--unpinned] [--secret-env <path-to-.env>]
// Extracts it (--appimage-extract, in a temporary folder) and checks:
// GramVault's own files, libtdjson.so against the pinned manifest, the glibc
// every binary inside needs, that the notices name every bundled system
// library, the media components, and with --secret-env the api_hash of that file in every byte.
// The bundled libraries come from the build system, so unlike the .deb the
// list of files is not closed. Runs on Linux (objdump).
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { closeSync, existsSync, lstatSync, mkdtempSync, openSync, readdirSync, readFileSync, readSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyCli } from './verify-cli.mjs';
import { GLIBC_MAX, glibcTooNew } from './linux-tdlib.mjs';
import { MEDIA_PLUGINS } from './appimage-media.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const image = args[0] ? resolve(args[0]) : null;
const unpinned = args.includes('--unpinned');
const secretAt = args.indexOf('--secret-env');
const secretEnv = secretAt >= 0 ? args[secretAt + 1] : null;
if (!image || (secretAt >= 0 && !secretEnv)) {
  console.error('Usage: node scripts/verify-appimage.mjs <gramvault-*.AppImage> [--unpinned] [--secret-env <path>]');
  process.exit(2);
}
const fail = (message) => { console.error(`verify-appimage: ${message}`); process.exit(1); };
const run = (program, list, options = {}) => execFileSync(program, list, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, ...options });
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

const version = JSON.parse(readFileSync(join(root, 'apps/desktop/tauri.conf.json'), 'utf8')).version;
if (basename(image) !== `gramvault-${version}-x86_64.AppImage`) fail(`${basename(image)} is not named gramvault-${version}-x86_64.AppImage`);
if (!(statSync(image).mode & 0o111)) fail('the AppImage is not executable');

const OURS = [
  'usr/bin/gramvault',
  'usr/bin/gramvault-cli',
  'usr/lib/gramvault/libtdjson.so',
  'usr/share/applications/GramVault.desktop',
  'usr/share/doc/gramvault/LICENSE.txt',
  'usr/share/doc/gramvault/THIRD_PARTY_NOTICES.txt',
  'usr/share/icons/hicolor/128x128/apps/gramvault.png',
];

function isElf(path) {
  const fd = openSync(path, 'r');
  try {
    const head = Buffer.alloc(4);
    return readSync(fd, head, 0, 4, 0) === 4 && head.equals(Buffer.from([0x7f, 0x45, 0x4c, 0x46]));
  } finally {
    closeSync(fd);
  }
}

function files(dir) {
  const found = [];
  const walk = (current) => {
    for (const name of readdirSync(current)) {
      const path = join(current, name);
      const stat = lstatSync(path);
      if (stat.isDirectory()) walk(path);
      else if (stat.isFile()) found.push(relative(dir, path));
    }
  };
  walk(dir);
  return found.sort();
}

const work = mkdtempSync(join(tmpdir(), 'gramvault-appimage-'));
try {
  run(image, ['--appimage-extract'], { cwd: work, stdio: ['ignore', 'ignore', 'pipe'] });
  const app = join(work, 'squashfs-root');
  for (const name of OURS) if (!existsSync(join(app, name))) fail(`missing from the AppImage: ${name}`);
  if (!(statSync(join(app, 'usr/bin/gramvault')).mode & 0o111)) fail('usr/bin/gramvault is not executable');

  // libtdjson.so: the pinned build. linuxdeploy adds RUNPATH $ORIGIN to every
  // library it bundles, which changes the file but not the code: then the
  // pinned file (the build input, checked against the manifest) must carry
  // the same GNU build ID, and $ORIGIN must be the only search path added.
  const bundled = join(app, 'usr/lib/gramvault/libtdjson.so');
  const library = readFileSync(bundled);
  let pinned = 'not checked (--unpinned)';
  if (!unpinned) {
    const manifestPath = join(root, 'native/artifacts.linux-x64.json');
    if (!existsSync(manifestPath)) fail('native/artifacts.linux-x64.json is not recorded');
    const file = JSON.parse(readFileSync(manifestPath, 'utf8')).files.find((entry) => entry.name === 'libtdjson.so');
    const isPinned = (bytes) => !!file && bytes.length === file.bytes && sha256(bytes) === file.sha256;
    if (isPinned(library)) pinned = 'matches native/artifacts.linux-x64.json';
    else {
      const source = join(root, '.local/tdlib-linux/lib/libtdjson.so');
      if (!existsSync(source) || !isPinned(readFileSync(source))) fail('libtdjson.so differs from the pinned manifest');
      const buildId = (path) => /Build ID:\s*([0-9a-f]+)/.exec(run('readelf', ['-n', path]))?.[1] ?? null;
      const id = buildId(source);
      if (!id || buildId(bundled) !== id) fail('libtdjson.so is not the pinned build (different build ID)');
      const paths = (path) => [...run('readelf', ['-d', path]).matchAll(/\((?:RPATH|RUNPATH)\)\s+Library r(?:un)?path: \[([^\]]*)\]/g)].map((match) => match[1]);
      if (paths(source).length || paths(bundled).some((entry) => entry !== '$ORIGIN')) fail(`libtdjson.so has an unexpected search path: ${paths(bundled).join(':')}`);
      pinned = `pinned build ${id.slice(0, 12)}, RUNPATH $ORIGIN added by linuxdeploy`;
    }
  }

  // Every binary inside: glibc no newer than the oldest supported system,
  // and every bundled one named in the notices.
  const all = files(app);
  const elves = all.filter((name) => isElf(join(app, name)));
  const notices = readFileSync(join(app, 'usr/share/doc/gramvault/THIRD_PARTY_NOTICES.txt'), 'utf8');
  if (!notices.includes('System libraries included in the AppImage')) fail('the notices do not list the bundled system libraries');
  let newest = [0, 0];
  for (const name of elves) {
    const versions = [...run('objdump', ['-T', join(app, name)]).matchAll(/GLIBC_([0-9.]+)/g)].map((match) => match[1]);
    for (const found of versions) {
      if (glibcTooNew(found) && !unpinned) fail(`${name} needs glibc ${found}; supported systems start at ${GLIBC_MAX.join('.')}`);
      const parts = found.split('.').map(Number);
      if (parts[0] > newest[0] || (parts[0] === newest[0] && (parts[1] ?? 0) > newest[1])) newest = [parts[0], parts[1] ?? 0];
    }
    if (!OURS.includes(name) && !notices.includes(name)) fail(`${name} is bundled but not named in the notices`);
  }

  // Films and music: the chosen plugins and no others, and the PulseAudio
  // client of the system.
  const media = 'usr/lib/gstreamer-1.0';
  const carried = all.filter((name) => dirname(name) === media).map((name) => basename(name));
  const wrong = [...MEDIA_PLUGINS.filter((name) => !carried.includes(name)).map((name) => `without ${name}`),
    ...carried.filter((name) => !MEDIA_PLUGINS.includes(name)).map((name) => `with ${name}`)];
  if (wrong.length) fail(`the media plugins are not the chosen ones: ${wrong.join(', ')}`);
  for (const name of ['apprun-hooks/linuxdeploy-plugin-gstreamer.sh', 'usr/lib/gstreamer1.0/gstreamer-1.0/gst-plugin-scanner']) {
    if (!all.includes(name)) fail(`missing from the AppImage: ${name}`);
  }
  if (!readFileSync(join(app, 'AppRun'), 'utf8').includes('linuxdeploy-plugin-gstreamer.sh')) fail('AppRun does not set up the media plugins');
  const pulse = all.filter((name) => basename(name).startsWith('libpulse'));
  if (pulse.length) fail(`${pulse.join(', ')} must come from the system (appimage-media.mjs)`);

  // Through the file itself, as a user would: the window must not open.
  const cli = verifyCli({ path: join(app, 'usr/bin/gramvault-cli'), version, fail });
  const through = run(image, ['cli', '--version'], { env: { ...process.env, APPIMAGE_EXTRACT_AND_RUN: '1' } }).trim();
  if (through !== `gramvault-cli ${version}`) fail(`"cli --version" on the AppImage says "${through}"`);

  let secret = 'not checked';
  if (secretEnv) {
    const hash = /^\s*TELEGRAM_API_HASH\s*=\s*"?([0-9a-fA-F]{32})"?\s*$/m.exec(readFileSync(secretEnv, 'utf8'))?.[1];
    if (!hash) fail('no TELEGRAM_API_HASH in the secret env file');
    const needles = [hash.toLowerCase(), hash.toUpperCase()].map((text) => Buffer.from(text, 'ascii'));
    for (const name of all) {
      const bytes = readFileSync(join(app, name));
      if (needles.some((needle) => bytes.includes(needle))) fail(`the development api_hash is inside ${name}`);
    }
    secret = 'absent';
  }
  console.log(JSON.stringify({ status: 'ok', version, files: all.length, binaries: elves.length, media_plugins: carried.length, libtdjson: pinned,
    glibc_newest: newest.join('.'), notices: 'name every bundled binary', cli, api_hash: secret }));
} finally {
  rmSync(work, { recursive: true, force: true });
}
