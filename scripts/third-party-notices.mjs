// THIRD_PARTY_NOTICES.txt for a GramVault package: the license texts of the
// native libraries, of the bundled icons, of the npm packages in the window
// and of the Rust crates linked into gramvault-desktop and into the command
// line program, gramvault-cli, for one platform.
// Used by prepare-msi.mjs (Windows) and prepare-deb.mjs (Linux). Reads files
// only; the one command it runs is `cargo metadata --locked`.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/**
 * The notices text. `native` lists [title, absolute path of its license
 * text]; `nativeExtra` adds sections as [title, lines]; `rustTarget` is the
 * Rust target whose crates are listed. Calls `fail` on anything missing.
 */
export function buildNotices({ root, native, nativeExtra = [], rustTarget, fail }) {
  const out = [];
  const seen = new Map();
  const licenseFile = /^(\w+_)?(licen[cs]e|copying|notice|unlicense)([-._].*)?$/i;

  function section(title, lines) {
    out.push('', '='.repeat(78), title, '='.repeat(78), ...lines);
  }

  /** License files of a package directory, also of the fonts and tables a crate
   * carries in `assets`; identical texts are printed once. */
  function texts(dir, owner) {
    const lines = [];
    const assets = join(dir, 'assets');
    const inAssets = existsSync(assets) && statSync(assets).isDirectory() ? readdirSync(assets).map((name) => `assets/${name}`) : [];
    for (const file of [...readdirSync(dir), ...inAssets].sort()) {
      const path = join(dir, file);
      const name = basename(file);
      if (!licenseFile.test(name) || !statSync(path).isFile()) continue;
      const text = readFileSync(path, 'utf8').replace(/\r\n/g, '\n').trim();
      const key = sha256(text);
      if (seen.has(key)) { lines.push('', `[${name}: same text as ${seen.get(key)}]`); continue; }
      seen.set(key, `${owner} (${name})`);
      lines.push('', `--- ${name} ---`, text);
    }
    return lines;
  }

  out.push(
    'GramVault — third-party notices',
    '',
    'GramVault is distributed under the GNU Affero General Public License v3.0 or later (file LICENSE).',
    'The program includes the components listed below, each under its own license.',
    'GramVault source code: https://github.com/Mik1810/GramVault',
  );

  // Native libraries shipped with the package.
  for (const [title, path] of native) {
    if (!existsSync(path)) fail(`notice ${path} missing`);
    section(title, ['', readFileSync(path, 'utf8').replace(/\r\n/g, '\n').trim()]);
  }
  for (const [title, lines] of nativeExtra) section(title, lines);

  const unicodeLicense = join(root, 'crates/domain/src/search_key/LICENSE-UNICODE.txt');
  section('Unicode Character Database 17.0.0 (case folding)', ['', readFileSync(unicodeLicense, 'utf8').trim()]);

  // Icons copied into the frontend.
  section('Atom Material Icons 2.0.1 and Material Icon Theme (file icons)', ['',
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
    section(`npm: ${name} ${value.version} — ${value.license ?? 'license not declared'}`, texts(dir, name));
  }

  // Rust crates linked into the two programs for this platform (normal
  // dependencies). --locked keeps the pinned versions; sources of crates used
  // only by other workspace members may still need a download on a fresh runner.
  const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--locked',
    '--filter-platform', rustTarget, '--features', 'gramvault-desktop/desktop-ui,gramvault-desktop/custom-protocol',
    '--manifest-path', join(root, 'Cargo.toml')], { cwd: root, maxBuffer: 256 * 1024 * 1024, encoding: 'utf8' }));
  const packages = new Map(metadata.packages.map((pkg) => [pkg.id, pkg]));
  const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
  const starts = ['gramvault-desktop', 'gramvault-cli'].map((name) =>
    metadata.packages.find((pkg) => pkg.name === name)?.id ?? fail(`${name} not found in cargo metadata`));
  const members = new Set(metadata.workspace_members);
  const reached = new Set();
  const queue = [...starts];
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
    section(`Rust: ${pkg.name} ${pkg.version} — ${pkg.license ?? 'see text'}${pkg.repository ? ` (${pkg.repository})` : ''}`,
      lines.length ? lines : ['', `Declared license: ${pkg.license ?? 'not declared'}. The package does not include a license file.`]);
  }

  return {
    text: `${out.join('\n')}\n`,
    crates: crates.length,
    npm: npmPackages.length,
    cratesWithoutLicense: crates.filter((pkg) => !pkg.license).map((pkg) => pkg.name),
  };
}
