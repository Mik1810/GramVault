/** The wording of a transfer's progress, in the notice and in Transfers. */

/**
 * Whether every byte has moved. A download says so with its last value; an
 * upload only by leaving the bar, since a file in parts counts one part at a
 * time.
 */
export function finished(wanted: 'upload' | 'download', transfer: { done: number; total: number } | null): boolean {
  return transfer === null || (wanted === 'download' && transfer.total > 0 && transfer.done >= transfer.total);
}

/** "Label: fact, fact - time left": one hyphen at most, before the time. */
export function line(label: string, facts: string[], left: string): string {
  const said = facts.filter(Boolean).join(', ');
  const head = [label, said].filter(Boolean).join(': ');
  return [head, left].filter(Boolean).join(' - ');
}
