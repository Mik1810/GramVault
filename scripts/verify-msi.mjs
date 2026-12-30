// Checks the files an MSI installs (#28) without installing it:
//   node scripts/verify-msi.mjs <installer.msi> [--secret-env <path-to-.env>]
// The MSI is unpacked with an administrative extraction (msiexec /a) into a
// temporary folder. Every file must be on the allowlist: the executable, the
// pinned DLLs with their exact SHA-256, LICENSE.txt and the notices. With
// --secret-env, the api_hash in that file is searched in every installed byte
// (ASCII and UTF-16); only "found" or "absent" is printed, never the value.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyCli } from './verify-cli.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const [msi, flag, secretEnv] = process.argv.slice(2);
const fail = (message) => { console.error(`verify-msi: ${message}`); process.exitCode = 1; throw new Error(message); };
if (!msi || (flag && flag !== '--secret-env') || (flag && !secretEnv)) {
  console.error('Usage: node scripts/verify-msi.mjs <installer.msi> [--secret-env <path>]');
  process.exit(2);
}
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

function walk(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? walk(path) : [path];
  });
}

const work = mkdtempSync(join(tmpdir(), 'gramvault-msi-'));
try {
  execFileSync('msiexec', ['/a', resolve(msi), '/qn', `TARGETDIR=${work}`], { stdio: 'inherit' });
  const files = walk(work).map((path) => ({ path, name: relative(work, path).replace(/\\/g, '/') }))
    .filter((file) => !file.name.toLowerCase().endsWith('.msi'));
  const manifest = JSON.parse(readFileSync(join(root, 'native/artifacts.windows-x64.json'), 'utf8'));
  const pinned = new Map(manifest.files.map((file) => [file.name.toLowerCase(), file]));
  // With the File Explorer package (#52), its certificate, and its logos with
  // their index, which Windows looks for beside the executable (Assets).
  const explorer = ['gramvault-explorer.msix', 'gramvault-explorer.cer', 'resources.pri'];
  const logos = readdirSync(join(root, 'packaging/windows/explorer/Assets')).map((name) => name.toLowerCase());
  const allowed = new Set(['gramvault.exe', 'gramvault-cli.exe', 'license.txt', 'third_party_notices.txt', ...explorer, ...pinned.keys()]);
  const installed = new Map();
  // All files sit in one folder, the DLLs beside the executable; only the
  // logos are in its Assets subfolder.
  const folder = dirname(files.find((file) => file.name.toLowerCase().endsWith('/gramvault.exe'))?.name ?? '');
  for (const file of files) {
    const base = file.name.split('/').pop().toLowerCase();
    const inAssets = dirname(file.name) === `${folder}/Assets`;
    if (inAssets) {
      if (!logos.includes(base)) fail(`unexpected file in Assets: ${file.name}`);
      continue;
    }
    if (dirname(file.name) !== folder) fail(`file outside the program folder: ${file.name}`);
    if (installed.has(base)) fail(`${base} appears twice`);
    installed.set(base, file);
    if (!allowed.has(base)) fail(`unexpected file in the package: ${file.name}`);
  }
  for (const name of allowed) if (!installed.has(name)) fail(`missing from the package: ${name}`);
  const assets = files.filter((file) => dirname(file.name) === `${folder}/Assets`).length;
  if (assets !== logos.length) fail(`Assets holds ${assets} logos, expected ${logos.length}`);
  const folders = new Set([folder]);
  for (const [name, pin] of pinned) {
    const bytes = readFileSync(installed.get(name).path);
    if (bytes.length !== pin.bytes || sha256(bytes) !== pin.sha256) fail(`${name} differs from the pinned manifest`);
  }
  if (!readFileSync(installed.get('license.txt').path, 'utf8').includes('GNU AFFERO GENERAL PUBLIC LICENSE')) fail('LICENSE.txt is not the AGPL');
  // The package is signed by the certificate shipped beside it. Windows
  // PowerShell started from PowerShell 7 (the CI runner's shell) inherits a
  // module path where it cannot load its own modules: it gets its default.
  const { PSModulePath: _, ...environment } = process.env;
  const powershell = (command) => execFileSync('powershell', ['-NoProfile', '-Command', command],
    { encoding: 'utf8', env: environment }).trim();
  const quote = (path) => `'${path.replace(/'/g, "''")}'`;
  const signer = powershell(
    `(Get-AuthenticodeSignature -LiteralPath ${quote(installed.get('gramvault-explorer.msix').path)}).SignerCertificate.Thumbprint`);
  const shipped = powershell(
    `(New-Object Security.Cryptography.X509Certificates.X509Certificate2(${quote(installed.get('gramvault-explorer.cer').path)})).Thumbprint`);
  if (!signer || signer !== shipped) fail('GramVault-Explorer.msix is not signed by GramVault-Explorer.cer');
  const { version } = JSON.parse(readFileSync(join(root, 'apps/desktop/tauri.conf.json'), 'utf8'));
  const cli = verifyCli({ path: installed.get('gramvault-cli.exe').path, version, fail });
  let secret = 'not checked';
  if (secretEnv) {
    const hash = /^\s*TELEGRAM_API_HASH\s*=\s*"?([0-9a-fA-F]{32})"?\s*$/m.exec(readFileSync(secretEnv, 'utf8'))?.[1];
    if (!hash) fail('no TELEGRAM_API_HASH in the given file');
    const needles = [hash.toLowerCase(), hash.toUpperCase()].flatMap((text) => [Buffer.from(text, 'ascii'), Buffer.from(text, 'utf16le')]);
    const found = files.some((file) => { const bytes = readFileSync(file.path); return needles.some((needle) => bytes.includes(needle)); });
    if (found) fail('the developer api_hash was found inside the package');
    secret = 'absent';
  }
  console.log(JSON.stringify({ status: 'ok', files: files.length, folder: [...folders][0], dlls_pinned: pinned.size, explorer_signer: signer, cli, api_hash: secret }));
} catch (error) {
  if (!process.exitCode) { console.error(`verify-msi: ${error.message}`); process.exitCode = 1; }
} finally {
  rmSync(work, { recursive: true, force: true });
}
