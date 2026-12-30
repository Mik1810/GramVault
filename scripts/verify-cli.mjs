// Checks the command line program found in a package (#128) by running it: the
// version of the app, the documented commands, and none of the developer tools,
// which sign in and out of Telegram and send messages. It opens nothing: only
// its help is asked for. Used by the verify-*.mjs of every package.
import { spawnSync } from 'node:child_process';

const COMMANDS = ['archives', 'list', 'verify-export', 'download', 'export', 'upload'];
const DEVELOPER = ['auth', 'inspect-channel', 'upload-probe', 'download-probe', 'history-probe', 'clear-cache-probe',
  'delete-probe', 'doctor', 'fsck', 'stats', 'lock-probe'];

/** `path`: the program, runnable on this system. Calls `fail` on a problem. */
export function verifyCli({ path, version, fail }) {
  const run = (...args) => spawnSync(path, args, { encoding: 'utf8' });
  const told = run('--version');
  if (told.error) fail(`gramvault-cli does not start: ${told.error.message}`);
  if (told.stdout.trim() !== `gramvault-cli ${version}`) fail(`gramvault-cli says "${told.stdout.trim()}", expected version ${version}`);
  const list = run('--help').stdout.replace(/\r\n/g, '\n').split('\nCommands:\n')[1]?.split('\n\n')[0] ?? '';
  const found = [...list.matchAll(/^ {2}([a-z][a-z-]*)/gm)].map((match) => match[1]).filter((name) => name !== 'help');
  if (found.join() !== COMMANDS.join()) fail(`gramvault-cli has the commands ${found.join(', ') || '(none)'}, expected ${COMMANDS.join(', ')}`);
  // Also those a help could hide.
  for (const name of DEVELOPER) if (run(name, '--help').status === 0) fail(`gramvault-cli ships the developer tool ${name}`);
  return `${COMMANDS.length} commands, no developer tools`;
}
