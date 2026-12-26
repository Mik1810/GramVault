/** The wording of a transfer's progress, in the notice and in Transfers. */

/**
 * Whether every byte has moved. A download says so with its last value; an
 * upload by leaving the bar, or by waiting with every byte sent: the last part
 * of a file in parts is being checked.
 */
export function finished(wanted: 'upload' | 'download', transfer: { done: number; total: number; waiting?: boolean } | null): boolean {
  return transfer === null || ((wanted === 'download' || !!transfer.waiting) && transfer.total > 0 && transfer.done >= transfer.total);
}

/** "Label: fact, fact - time left": one hyphen at most, before the time. */
export function line(label: string, facts: string[], left: string): string {
  const said = facts.filter(Boolean).join(', ');
  const head = [label, said].filter(Boolean).join(': ');
  return [head, left].filter(Boolean).join(' - ');
}
