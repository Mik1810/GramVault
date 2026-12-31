// Builds the AppImage (#60), from apps/desktop:
//   npm run desktop:appimage [-- <more options of tauri build>]
// Tauri's folder tells which system libraries the AppImage carries: their
// notices (prepare-appimage.mjs) go into that folder, which is packed again
// without building the app a second time. Tauri's linuxdeploy adds the
// GStreamer plugins chosen in appimage-media.mjs, which must be installed.
// GRAMVAULT_UNPINNED=1 accepts a TDLib that is not the recorded one.
import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { MEDIA_PACKAGES, MEDIA_PLUGINS, SYSTEM_LIBRARIES } from './appimage-media.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const desktop = join(root, 'apps/desktop');
const fail = (message) => { console.error(`build-appimage: ${message}`); process.exit(1); };
const run = (program, args, env = {}) => {
  const { status, error } = spawnSync(program, args, { cwd: desktop, stdio: 'inherit', env: { ...process.env, ...env } });
  if (error) fail(`${program}: ${error.message}`);
  if (status !== 0) process.exit(status ?? 1);
};

// linuxdeploy takes every plugin of one folder: here only the chosen ones.
const installed = '/usr/lib/x86_64-linux-gnu/gstreamer-1.0';
const missing = MEDIA_PLUGINS.filter((name) => !existsSync(join(installed, name)));
if (missing.length) fail(`missing in ${installed}: ${missing.join(', ')}. Install ${MEDIA_PACKAGES.join(' ')}`);
const plugins = join(root, 'target/appimage/gstreamer-1.0');
rmSync(plugins, { recursive: true, force: true });
mkdirSync(plugins, { recursive: true });
for (const name of MEDIA_PLUGINS) copyFileSync(join(installed, name), join(plugins, name));

const prepare = join(root, 'scripts/prepare-appimage.mjs');
const build = () => run('tauri', ['build', '--config', 'tauri.appimage.conf.json', ...process.argv.slice(2), '--bundles', 'appimage', '--', '--locked'],
  { GSTREAMER_PLUGINS_DIR: plugins, LINUXDEPLOY_EXCLUDED_LIBRARIES: SYSTEM_LIBRARIES.join(';') });
run(process.execPath, [prepare]);
build();
run(process.execPath, [prepare, '--appdir', 'auto']);

// The tool linuxdeploy packed the folder with, which Tauri downloaded. Tauri
// goes on without it if that download fails: then everything is built again.
const packer = join(process.env.XDG_CACHE_HOME || join(homedir(), '.cache'), 'tauri/linuxdeploy-plugin-appimage.AppImage');
if (existsSync(packer)) {
  const target = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(root, 'target');
  const folder = join(target, 'release/bundle/appimage');
  const images = readdirSync(folder).filter((name) => name.endsWith('.AppImage'));
  if (images.length !== 1) fail(`expected one AppImage in ${folder}, found ${images.length}`);
  const appdir = join(folder, 'GramVault.AppDir');
  copyFileSync(join(root, 'target/appimage/THIRD_PARTY_NOTICES.txt'), join(appdir, 'usr/share/doc/gramvault/THIRD_PARTY_NOTICES.txt'));
  const image = join(folder, images[0]);
  rmSync(image);
  run(packer, ['--appdir', appdir], { OUTPUT: image, ARCH: 'x86_64', APPIMAGE_EXTRACT_AND_RUN: '1' });
  if (!existsSync(image)) fail(`${image} was not written`);
} else {
  console.warn(`build-appimage: ${packer} is missing, building again`);
  build();
}
