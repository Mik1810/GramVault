/**
 * Which finished command the main notice may show (UI-04): only outcomes of
 * the archive open now. A channel check names its archive (`vault_id`) and
 * is shown only while that archive is open; any other outcome counts only
 * if it finished after the archive was opened, so switching archives never
 * brings back a notice of the previous one.
 */
export type Outcome = { id: number; command: string; result: unknown };

/** The open archive, and the newest outcome that existed when it was opened. */
export type Scope = { vault: string | null; since: number };

function owner(item: Outcome): string | null {
  const vault = (item.result as { vault_id?: unknown } | null)?.vault_id;
  return typeof vault === 'string' ? vault : null;
}

/** Whether an outcome belongs to the archive open in `scope`. */
export function inScope(item: Outcome, scope: Scope): boolean {
  const archive = owner(item);
  return archive !== null ? archive === scope.vault : item.id > scope.since;
}

/** The newest outcome of `commands` that belongs to the open archive; results are newest first. */
export function shownOutcome<T extends Outcome>(results: readonly T[], commands: ReadonlySet<string>, scope: Scope): T | undefined {
  return results.find((item) => commands.has(item.command) && inScope(item, scope));
}

/** The scope after a render: unchanged for the same archive, reset when another one opens. */
export function nextScope(previous: Scope | null, vault: string | null, results: readonly Outcome[]): Scope {
  if (previous && previous.vault === vault) return previous;
  return { vault, since: results.reduce((newest, item) => Math.max(newest, item.id), -1) };
}
