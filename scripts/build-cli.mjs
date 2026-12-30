// The command line program the packages ship (#128): gramvault-cli without its
// developer tools (sign-in, probes that send messages), copied to
// target/cli/gramvault-cli[.exe], where the package configurations take it.
// Called by prepare-msi.mjs, prepare-deb.mjs and prepare-appimage.mjs.
import { execFileSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync } from 'node:fs';
import { join, resolve } from 'node:path';

const name = `gramvault-cli${process.platform === 'win32' ? '.exe' : ''}`;

export function buildCli(root) {
  execFileSync('cargo', ['build', '--release', '--locked', '-p', 'gramvault-cli', '--no-default-features',
    '--manifest-path', join(root, 'Cargo.toml')], { cwd: root, stdio: ['ignore', 'inherit', 'inherit'] });
  const target = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(root, 'target');
  const folder = join(root, 'target/cli');
  mkdirSync(folder, { recursive: true });
  const path = join(folder, name);
  copyFileSync(join(target, 'release', name), path);
  chmodSync(path, 0o755);
  return path;
}
