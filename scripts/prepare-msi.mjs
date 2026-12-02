// Prepares what the Windows installer ships besides the executable (#28):
//   1. checks the native DLLs in .local/tdlib/bin against the pinned manifest
//      native/artifacts.windows-x64.json (name, size, SHA-256);
//   2. writes target/msi/THIRD_PARTY_NOTICES.txt with the license texts of the
//      Rust crates and npm packages compiled into the app, of the native
//      libraries and of the bundled icons;
//   3. writes target/msi/LICENSE.rtf, the AGPL with whole paragraphs, for the
//      license page of the installer.
// Run from anywhere: node scripts/prepare-msi.mjs. Reads files only; the one
// command it runs is `cargo metadata --locked`.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const fail = (message) => { console.error(`prepare-msi: ${message}`); process.exit(1); };
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

// 1. Native DLLs: exactly the pinned files, byte for byte.
const manifest = JSON.parse(readFileSync(join(root, 'native/artifacts.windows-x64.json'), 'utf8'));
const bin = join(root, '.local/tdlib/bin');
if (!existsSync(bin)) fail('.local/tdlib/bin is missing: build or restore the pinned TDLib bundle first.');
for (const file of manifest.files) {
  const path = join(bin, file.name);
  if (!existsSync(path)) fail(`${file.name} missing from .local/tdlib/bin`);
  const bytes = readFileSync(path);
  if (bytes.length !== file.bytes || sha256(bytes) !== file.sha256) fail(`${file.name} differs from the pinned manifest`);
}
const dlls = manifest.files.map((file) => file.name).filter((name) => name.endsWith('.dll'));
if (!dlls.includes('tdjson.dll')) fail('tdjson.dll is not in the manifest');

// 2. Notices.
const out = [];
const seen = new Map();
const licenseFile = /^(licen[cs]e|copying|notice|unlicense)([-._].*)?$/i;

function section(title, lines) {
  out.push('', '='.repeat(78), title, '='.repeat(78), ...lines);
}

/** License files of a package directory; identical texts are printed once. */
function texts(dir, owner) {
  const lines = [];
  for (const name of readdirSync(dir).sort()) {
    const path = join(dir, name);
    if (!licenseFile.test(name) || !statSync(path).isFile()) continue;
    const text = readFileSync(path, 'utf8').replace(/\r\n/g, '\n').trim();
    const key = sha256(text);
    if (seen.has(key)) { lines.push('', `[${name}: stesso testo di ${seen.get(key)}]`); continue; }
    seen.set(key, `${owner} (${name})`);
    lines.push('', `--- ${name} ---`, text);
  }
  return lines;
}

out.push(
  'GramVault — avvisi di terze parti',
  '',
  'GramVault è distribuito con la GNU Affero General Public License v3.0 o successiva (file LICENSE).',
  'Il programma include i componenti elencati qui sotto, ciascuno con la propria licenza.',
  'Codice sorgente di GramVault: https://github.com/Mik1810/GramVault',
);

// Native libraries shipped as DLLs.
const nativeNotices = [['TDLib', 'TDLib.txt'], ['OpenSSL', 'openssl.txt'], ['zlib', 'zlib.txt']];
for (const [name, file] of nativeNotices) {
  const path = join(root, '.local/tdlib/licenses', file);
  if (!existsSync(path)) fail(`notice ${file} missing from .local/tdlib/licenses`);
  section(`${name} (libreria nativa, ${manifest.tdlib_revision && name === 'TDLib' ? `commit ${manifest.tdlib_revision}` : 'vcpkg'})`,
    ['', readFileSync(path, 'utf8').replace(/\r\n/g, '\n').trim()]);
}
section('Microsoft Visual C++ Runtime', ['',
  'Le DLL vcruntime140*, msvcp140*, concrt140 e vccorlib140 sono file ridistribuibili di Microsoft',
  'Visual C++, distribuiti accanto al programma secondo le condizioni di licenza di Visual Studio.']);

// Icons copied into the frontend.
section('Atom Material Icons 2.0.1 e Material Icon Theme (icone dei file)', ['',
  'MIT License', '',
  'Copyright (c) 2023 Elior "Mallowigi" Boukhobza and Philipp "PKief" Kief',
  'Copyright (c) 2021 Philipp Kief', '',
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
  'CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.']);

// npm packages bundled into the window (production dependencies only).
const desktop = join(root, 'apps/desktop');
const lock = JSON.parse(readFileSync(join(desktop, 'package-lock.json'), 'utf8'));
const npmPackages = Object.entries(lock.packages)
  .filter(([key, value]) => key.startsWith('node_modules/') && !value.dev && !value.optional)
  .sort(([a], [b]) => a.localeCompare(b));
for (const [key, value] of npmPackages) {
  const dir = join(desktop, key);
  if (!existsSync(dir)) fail(`${key} not installed: run npm ci in apps/desktop`);
  const name = key.slice('node_modules/'.length);
  section(`npm: ${name} ${value.version} — ${value.license ?? 'licenza non dichiarata'}`, texts(dir, name));
}

// Rust crates linked into gramvault-desktop for Windows (normal dependencies).
// --locked keeps the pinned versions; sources of crates used only by other
// workspace members may still need a download on a fresh CI runner.
const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--locked',
  '--filter-platform', 'x86_64-pc-windows-msvc', '--features', 'gramvault-desktop/desktop-ui,gramvault-desktop/custom-protocol',
  '--manifest-path', join(root, 'Cargo.toml')], { cwd: root, maxBuffer: 256 * 1024 * 1024, encoding: 'utf8' }));
const packages = new Map(metadata.packages.map((pkg) => [pkg.id, pkg]));
const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
const start = metadata.packages.find((pkg) => pkg.name === 'gramvault-desktop');
if (!start) fail('gramvault-desktop not found in cargo metadata');
const members = new Set(metadata.workspace_members);
const reached = new Set();
const queue = [start.id];
while (queue.length) {
  const id = queue.pop();
  if (reached.has(id)) continue;
  reached.add(id);
  for (const dep of nodes.get(id)?.deps ?? []) {
    if (dep.dep_kinds.some((kind) => kind.kind === null)) queue.push(dep.pkg);
  }
}
const crates = [...reached].filter((id) => !members.has(id)).map((id) => packages.get(id))
  .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
for (const pkg of crates) {
  const lines = texts(dirname(pkg.manifest_path), `${pkg.name} ${pkg.version}`);
  if (pkg.license_file) {
    const path = join(dirname(pkg.manifest_path), pkg.license_file);
    if (existsSync(path) && !lines.some((line) => line.includes(pkg.license_file))) lines.push('', readFileSync(path, 'utf8').trim());
  }
  section(`Rust: ${pkg.name} ${pkg.version} — ${pkg.license ?? 'vedi testo'}${pkg.repository ? ` (${pkg.repository})` : ''}`,
    lines.length ? lines : ['', `Licenza dichiarata: ${pkg.license ?? 'non dichiarata'}. Il pacchetto non include un file di licenza.`]);
}

const target = join(root, 'target/msi');
mkdirSync(target, { recursive: true });
writeFileSync(join(target, 'THIRD_PARTY_NOTICES.txt'), `${out.join('\n')}\n`);

// 3. The license page of the installer. LICENSE breaks its lines by hand
// every ~70 characters; the installer would turn each break into a new
// paragraph and wrap again, so the RTF it shows joins each paragraph's lines.
const rtfText = (text) => [...text].map((char) => {
  if (char === '\\' || char === '{' || char === '}') return `\\${char}`;
  const code = char.codePointAt(0);
  return code > 127 ? `\\u${code > 32767 ? code - 65536 : code}?` : char;
}).join('');
const paragraphs = readFileSync(join(root, 'LICENSE'), 'utf8').replace(/\r\n/g, '\n').split(/\n\s*\n/)
  .map((block) => block.split('\n').map((line) => line.trim()).filter(Boolean).join(' '))
  .filter(Boolean);
// One \par per paragraph with a small space after it (\sa120 = 6 pt): an
// empty paragraph would take the dialog's larger default font and leave a
// wide gap.
writeFileSync(join(target, 'LICENSE.rtf'),
  `{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0\\fswiss Segoe UI;}}\n${paragraphs.map((text) => `\\pard\\sa120\\f0\\fs17 ${rtfText(text)}\\par`).join('\n')}\n}\n`);
const missing = crates.filter((pkg) => !pkg.license).map((pkg) => pkg.name);
console.log(JSON.stringify({ dlls: dlls.length, crates: crates.length, npm: npmPackages.length,
  notices: 'target/msi/THIRD_PARTY_NOTICES.txt', crates_without_license_field: missing }));
