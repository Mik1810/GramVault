// Prepares what the Windows installer ships besides the executable (#28):
//   1. checks the native DLLs in .local/tdlib/bin against the pinned manifest
//      native/artifacts.windows-x64.json (name, size, SHA-256);
//   2. writes target/msi/THIRD_PARTY_NOTICES.txt with the license texts of the
//      Rust crates and npm packages compiled into the app, of the native
//      libraries and of the bundled icons (scripts/third-party-notices.mjs);
//   3. writes target/msi/LICENSE-installer.txt, the AGPL with one paragraph
//      per line, for the license page of the installer;
//   4. builds the command line program into target/cli (build-cli.mjs).
// Run from anywhere: node scripts/prepare-msi.mjs.
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { buildNotices } from './third-party-notices.mjs';
import { buildCli } from './build-cli.mjs';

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

// The File Explorer package (#52), built and signed before: by the CI with
// the project certificate, locally with a throwaway one.
for (const name of ['GramVault-Explorer.msix', 'GramVault-Explorer.cer', 'explorer-external/resources.pri']) {
  if (!existsSync(join(root, 'target/msi', name))) {
    fail(`target/msi/${name} is missing: run scripts/build-explorer-package.ps1 first.`);
  }
}

// 2. Notices.
const licenses = join(root, '.local/tdlib/licenses');
const notices = buildNotices({
  root,
  fail,
  rustTarget: 'x86_64-pc-windows-msvc',
  native: [
    [`TDLib (native library, commit ${manifest.tdlib_revision})`, join(licenses, 'TDLib.txt')],
    ['OpenSSL (native library, vcpkg)', join(licenses, 'openssl.txt')],
    ['zlib (native library, vcpkg)', join(licenses, 'zlib.txt')],
  ],
  nativeExtra: [['Microsoft Visual C++ Runtime', ['',
    'The DLLs vcruntime140*, msvcp140*, concrt140 and vccorlib140 are redistributable files of Microsoft',
    'Visual C++, shipped next to the program under the license terms of Visual Studio.']]],
});
const target = join(root, 'target/msi');
mkdirSync(target, { recursive: true });
writeFileSync(join(target, 'THIRD_PARTY_NOTICES.txt'), notices.text);

// 3. The license page of the installer. Tauri wraps the license file in its
// own RTF and turns every line break into a paragraph with space after it.
// LICENSE breaks its lines by hand every ~70 characters and separates
// paragraphs with blank lines, so the installer gets one paragraph per line
// and no blank lines.
const paragraphs = readFileSync(join(root, 'LICENSE'), 'utf8').replace(/\r\n/g, '\n').split(/\n\s*\n/)
  .map((block) => block.split('\n').map((line) => line.trim()).filter(Boolean).join(' '))
  .filter(Boolean);
writeFileSync(join(target, 'LICENSE-installer.txt'), `${paragraphs.join('\n')}\n`);

// 4. The command line program.
buildCli(root);
console.log(JSON.stringify({ dlls: dlls.length, crates: notices.crates, npm: notices.npm,
  notices: 'target/msi/THIRD_PARTY_NOTICES.txt', crates_without_license_field: notices.cratesWithoutLicense }));
