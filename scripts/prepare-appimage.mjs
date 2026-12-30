// Prepares what the AppImage ships besides the executable (#60):
//   1. checks libtdjson.so as for the .deb (linux-tdlib.mjs);
//   2. writes target/appimage/THIRD_PARTY_NOTICES.txt;
//   3. builds the command line program into target/cli (build-cli.mjs).
// Unlike the .deb, the AppImage carries the system libraries GramVault needs
// (WebKitGTK, GTK, GLib...), copied by Tauri's linuxdeploy from the build
// system. Their licenses go into the notices, found through the packages of
// the build system (dpkg). That needs the AppDir of a first build, so
// npm run desktop:appimage builds twice: once to learn what is bundled, then
// with the complete notices. Without --appdir only GramVault's own
// components are listed.
//   node scripts/prepare-appimage.mjs [--unpinned] [--appdir <AppDir>|auto]
// GRAMVAULT_UNPINNED=1 works as --unpinned.
import { execFileSync } from 'node:child_process';
import { existsSync, lstatSync, mkdirSync, openSync, readdirSync, readFileSync, readSync, closeSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkTdjson } from './linux-tdlib.mjs';
import { buildNotices } from './third-party-notices.mjs';
import { buildCli } from './build-cli.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const fail = (message) => { console.error(`prepare-appimage: ${message}`); process.exit(1); };
const args = process.argv.slice(2);
const unpinned = args.includes('--unpinned') || process.env.GRAMVAULT_UNPINNED === '1';
const appdirAt = args.indexOf('--appdir');
let appdir = appdirAt >= 0 ? args[appdirAt + 1] : null;
if (appdir === 'auto') {
  const target = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(root, 'target');
  appdir = join(target, 'release/bundle/appimage/GramVault.AppDir');
}
if (appdirAt >= 0 && !appdir) fail('--appdir needs a path');
if (appdir && !existsSync(appdir)) fail(`${appdir} does not exist: build the AppImage once first`);

// 1. libtdjson.so: the pinned build, byte for byte.
const { built, install, pinned } = checkTdjson({ root, unpinned, fail, tool: 'prepare-appimage' });

// 2. The system libraries in the AppDir, by package of the build system.
const OURS = new Set(['usr/bin/gramvault', 'usr/bin/gramvault-cli', 'usr/lib/gramvault/libtdjson.so']);

function isElf(path) {
  const fd = openSync(path, 'r');
  try {
    const head = Buffer.alloc(4);
    return readSync(fd, head, 0, 4, 0) === 4 && head.equals(Buffer.from([0x7f, 0x45, 0x4c, 0x46]));
  } finally {
    closeSync(fd);
  }
}

/** Every ELF file of the AppDir that GramVault did not build, relative paths. */
function bundledElves(dir) {
  const found = [];
  const walk = (current) => {
    for (const name of readdirSync(current).sort()) {
      const path = join(current, name);
      const stat = lstatSync(path);
      if (stat.isDirectory()) walk(path);
      else if (stat.isFile() && !OURS.has(relative(dir, path)) && isElf(path)) found.push(relative(dir, path));
    }
  };
  walk(join(dir, 'usr'));
  return found;
}

/** basename -> packages that install a file of that name under a lib directory. */
function dpkgOwners() {
  const owners = new Map();
  const info = '/var/lib/dpkg/info';
  for (const list of readdirSync(info).filter((name) => name.endsWith('.list'))) {
    const pkg = list.slice(0, -'.list'.length);
    for (const line of readFileSync(join(info, list), 'utf8').split('\n')) {
      if (!/^\/(usr\/)?lib(64|x32)?\//.test(line)) continue;
      const name = basename(line);
      if (!owners.has(name)) owners.set(name, new Set());
      owners.get(name).add(pkg);
    }
  }
  return owners;
}

function systemSections(dir) {
  const os = Object.fromEntries(readFileSync('/etc/os-release', 'utf8').split('\n')
    .map((line) => /^([A-Z_]+)="?([^"]*)"?$/.exec(line)).filter(Boolean).map((match) => [match[1], match[2]]));
  const owners = dpkgOwners();
  const byPackage = new Map();
  const unowned = [];
  for (const file of bundledElves(dir)) {
    const candidates = [...(owners.get(basename(file)) ?? [])];
    // Prefer the build architecture when a name exists for several.
    const pkg = candidates.find((name) => name.endsWith(':amd64')) ?? candidates[0];
    if (!pkg) { unowned.push(file); continue; }
    if (!byPackage.has(pkg)) byPackage.set(pkg, []);
    byPackage.get(pkg).push(file);
  }
  if (unowned.length) fail(`no system package owns these bundled files: ${unowned.join(', ')}`);
  const sourceUrl = (source, version) => os.ID === 'debian'
    ? `https://sources.debian.org/src/${source}/${version}/`
    : `https://launchpad.net/ubuntu/+source/${source}/${version}`;
  const sections = [['System libraries included in the AppImage', ['',
    `The AppImage contains, unmodified, these libraries of ${os.PRETTY_NAME ?? 'the system'}, the system it is built on.`,
    'They are linked dynamically: they can be replaced with other compatible versions by extracting the AppImage',
    '(--appimage-extract) and changing the files in usr/lib. The source code of each library, in the included',
    'version, is at the address given in its section.',
  ]]];
  for (const pkg of [...byPackage.keys()].sort()) {
    const [name] = pkg.split(':');
    const [version, source, sourceVersion] = execFileSync('dpkg-query', ['-W', '-f', '${Version}\t${source:Package}\t${source:Version}', pkg], { encoding: 'utf8' }).split('\t');
    const copyright = join('/usr/share/doc', name, 'copyright');
    const text = existsSync(copyright) ? readFileSync(copyright, 'utf8').replace(/\r\n/g, '\n').trim() : null;
    if (!text) fail(`${copyright} is missing`);
    sections.push([`System library: ${name} ${version}`, ['',
      `Files: ${byPackage.get(pkg).sort().join(', ')}`,
      `Source: ${source} ${sourceVersion}, ${sourceUrl(source, sourceVersion)}`,
      '', text]]);
  }
  return { sections, packages: byPackage.size, files: [...byPackage.values()].reduce((sum, list) => sum + list.length, 0) };
}

// The launcher at the root of the AppDir and the runtime at the start of the
// file come from the AppImage project, not from a system package.
const APPIMAGE_RUNTIME = ['AppRun, AppRun.wrapped and AppImage runtime (AppImage project, MIT License)', ['',
  'Files: AppRun, AppRun.wrapped (launcher, from AppImageKit) and the runtime at the start of the .AppImage file (type2-runtime).',
  'Sources: https://github.com/AppImage/AppImageKit and https://github.com/AppImage/type2-runtime', '',
  'MIT License', '',
  'Copyright (c) 2004-24 Simon Peter and contributors', '',
  'Permission is hereby granted, free of charge, to any person obtaining a copy of this software and',
  'associated documentation files (the "Software"), to deal in the Software without restriction,',
  'including without limitation the rights to use, copy, modify, merge, publish, distribute,',
  'sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is',
  'furnished to do so, subject to the following conditions:', '',
  'The above copyright notice and this permission notice shall be included in all copies or',
  'substantial portions of the Software.', '',
  'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT',
  'NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND',
  'NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES',
  'OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN',
  'CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.']];

const system = appdir ? systemSections(appdir) : { sections: [], packages: 0, files: 0 };
system.sections.push(APPIMAGE_RUNTIME);
const notices = buildNotices({
  root,
  fail,
  rustTarget: 'x86_64-unknown-linux-gnu',
  native: [[`TDLib (native library, commit ${built.tdlib_revision})`, join(install, 'licenses/TDLib.txt')]],
  nativeExtra: system.sections,
});
const target = join(root, 'target/appimage');
mkdirSync(target, { recursive: true });
writeFileSync(join(target, 'THIRD_PARTY_NOTICES.txt'), notices.text);

// 3. The command line program.
buildCli(root);
console.log(JSON.stringify({ pinned, glibc: built.glibc_max, crates: notices.crates, npm: notices.npm,
  system_packages: system.packages, system_files: system.files, notices: 'target/appimage/THIRD_PARTY_NOTICES.txt' }));
