/**
 * The operations queued on a copy that lost a fork (STORAGE-03), counted by
 * kind as the session reports them. The realignment cancels them; the card
 * says how many and, when there are several kinds, which.
 */
export type QueuedKind = 'upload' | 'folder' | 'rename' | 'move' | 'trash' | 'other';
export type Queued = Partial<Record<QueuedKind, number>>;
const KINDS: readonly QueuedKind[] = ['upload', 'folder', 'rename', 'move', 'trash', 'other'];

export function queuedTotal(queued: Queued): number {
  return KINDS.reduce((sum, kind) => sum + (queued[kind] ?? 0), 0);
}

/** The kinds present with their counts, in a fixed order; none when only one kind is present. */
export function detailedKinds(queued: Queued): [QueuedKind, number][] {
  const present = KINDS.filter((kind) => (queued[kind] ?? 0) > 0).map((kind): [QueuedKind, number] => [kind, queued[kind] ?? 0]);
  return present.length < 2 ? [] : present;
}
