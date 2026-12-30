// Checks the GramVault Flatpak bundle before it is published (#60):
//   node scripts/verify-flatpak.mjs <gramvault-*.flatpak> [--unpinned] [--secret-env <path-to-.env>]
// Installs the bundle, without its runtime, into a temporary Flatpak user
// folder and checks: the closed list of files, libtdjson.so identical to the
// pinned manifest, the renamed menu entry and icons, the exact permissions
// (no more, no fewer than the manifest's), and with --secret-env the api_hash
// of that file in every byte. Needs the flatpak command.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, lstatSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyCli } from './verify-cli.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const bundle = args[0] ? resolve(args[0]) : null;
const unpinned = args.includes('--unpinned');
const secretAt = args.indexOf('--secret-env');
const secretEnv = secretAt >= 0 ? args[secretAt + 1] : null;
if (!bundle || (secretAt >= 0 && !secretEnv)) {
  console.error('Usage: node scripts/verify-flatpak.mjs <gramvault-*.flatpak> [--unpinned] [--secret-env <path>]');
  process.exit(2);
}
class Failure extends Error {}
/** Stops the check; the temporary Flatpak folder is still removed. */
const fail = (message) => { throw new Failure(message); };
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

const APP = 'io.github.Mik1810.GramVault';
const version = JSON.parse(readFileSync(join(root, 'apps/desktop/tauri.conf.json'), 'utf8')).version;
if (basename(bundle) !== `gramvault-${version}-x86_64.flatpak`) {
  console.error(`verify-flatpak: ${basename(bundle)} is not named gramvault-${version}-x86_64.flatpak`);
  process.exit(1);
}

const FILES = [
  'bin/gramvault',
  'bin/gramvault-cli',
  'lib/gramvault/libtdjson.so',
  `share/applications/${APP}.desktop`,
  ...['32x32', '64x64', '128x128', '512x512'].map((size) => `share/icons/hicolor/${size}/apps/${APP}.png`),
  'share/doc/gramvault/LICENSE.txt',
  'share/doc/gramvault/THIRD_PARTY_NOTICES.txt',
  `share/metainfo/${APP}.metainfo.xml`,
];
// Written by Flatpak itself: the build manifest and the AppStream catalog
// composed from the metainfo (flatpak-builder), the install marker (.ref).
const GENERATED = (name) => ['manifest.json', '.ref'].includes(name) || name.startsWith('share/app-info/');

// Every permission, exactly: a new one must be added here on purpose.
const PERMISSIONS = {
  Application: { name: APP, runtime: 'org.gnome.Platform/x86_64/51', command: 'gramvault' },
  Context: { shared: 'ipc;network;', sockets: 'fallback-x11;pulseaudio;wayland;', devices: 'dri;', filesystems: 'xdg-download;' },
  'Session Bus Policy': { 'org.freedesktop.secrets': 'talk' },
  'System Bus Policy': { 'org.freedesktop.NetworkManager': 'talk' },
};

function ini(text) {
  const sections = {};
  let current = null;
  for (const line of text.split('\n')) {
    const header = /^\[(.+)\]$/.exec(line.trim());
    if (header) { current = sections[header[1]] = {}; continue; }
    const pair = /^([^=#]+)=(.*)$/.exec(line);
    if (pair && current) current[pair[1].trim()] = pair[2].trim();
  }
  return sections;
}

/**
 * A Flatpak list such as "network;ipc;" in a fixed order, to compare. Older
 * flatpak (Ubuntu 24.04's) writes x11 next to fallback-x11, for versions that
 * do not know fallback-x11; newer ones use X11 only without Wayland, so the
 * pair means fallback-x11 alone.
 */
function sorted(value) {
  const items = new Set(value.split(';').filter(Boolean));
  if (items.has('fallback-x11')) items.delete('x11');
  return `${[...items].sort().join(';')};`;
}

function files(dir) {
  const found = [];
  const walk = (current) => {
    for (const name of readdirSync(current)) {
      const path = join(current, name);
      const stat = lstatSync(path);
      if (stat.isDirectory()) walk(path);
      else found.push(relative(dir, path));
    }
  };
  walk(dir);
  return found.sort();
}

const work = mkdtempSync(join(tmpdir(), 'gramvault-flatpak-'));
const env = { ...process.env, FLATPAK_USER_DIR: join(work, 'user') };
const flatpak = (list) => execFileSync('flatpak', list, { env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
try {
  flatpak(['install', '--user', '--noninteractive', '--no-deps', '--no-related', '--bundle', bundle]);
  const location = flatpak(['info', '--user', '--show-location', APP]).trim();
  const app = join(location, 'files');

  const all = files(app);
  for (const name of FILES) if (!all.includes(name)) fail(`missing from the Flatpak: ${name}`);
  const extra = all.filter((name) => !FILES.includes(name) && !GENERATED(name));
  if (extra.length) fail(`unexpected files in the Flatpak: ${extra.join(', ')}`);
  for (const name of ['bin/gramvault', 'bin/gramvault-cli']) {
    if (!(statSync(join(app, name)).mode & 0o111)) fail(`${name} is not executable`);
  }
  // Run outside the sandbox: its help needs nothing from the runtime.
  const cli = verifyCli({ path: join(app, 'bin/gramvault-cli'), version, fail });

  const desktop = readFileSync(join(app, `share/applications/${APP}.desktop`), 'utf8');
  if (!/^Icon=io\.github\.Mik1810\.GramVault$/m.test(desktop)) fail('the menu entry does not use the app icon');
  if (!/^Exec=gramvault\b/m.test(desktop)) fail('the menu entry does not start gramvault');

  const library = readFileSync(join(app, 'lib/gramvault/libtdjson.so'));
  let pinned = 'not checked (--unpinned)';
  if (!unpinned) {
    const manifestPath = join(root, 'native/artifacts.linux-x64.json');
    if (!existsSync(manifestPath)) fail('native/artifacts.linux-x64.json is not recorded');
    const file = JSON.parse(readFileSync(manifestPath, 'utf8')).files.find((entry) => entry.name === 'libtdjson.so');
    if (!file || library.length !== file.bytes || sha256(library) !== file.sha256) fail('libtdjson.so differs from the pinned manifest');
    pinned = 'matches native/artifacts.linux-x64.json';
  }

  const metadata = ini(readFileSync(join(location, 'metadata'), 'utf8'));
  for (const [section, expected] of Object.entries(PERMISSIONS)) {
    const found = metadata[section] ?? {};
    const keys = section === 'Application' ? Object.keys(expected) : [...new Set([...Object.keys(expected), ...Object.keys(found)])];
    for (const key of keys) {
      const want = expected[key];
      const have = found[key];
      const same = want !== undefined && have !== undefined && (section === 'Application' || want === 'talk' ? have === want : sorted(have) === want);
      if (!same) fail(`permission ${section} ${key}: expected ${want ?? '(none)'}, found ${have ?? '(none)'}`);
    }
  }
  for (const section of Object.keys(metadata)) {
    if (/Policy$/.test(section) && !PERMISSIONS[section]) fail(`unexpected permissions: [${section}]`);
  }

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
  console.log(JSON.stringify({ status: 'ok', version, app: APP, files: all.length, libtdjson: pinned,
    runtime: metadata.Application.runtime, permissions: 'exactly the manifest\'s', cli, api_hash: secret }));
} catch (error) {
  console.error(`verify-flatpak: ${error instanceof Failure ? error.message : error.stderr?.toString().trim() || error.message}`);
  process.exitCode = 1;
} finally {
  rmSync(work, { recursive: true, force: true });
}
