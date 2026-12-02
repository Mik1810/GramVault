/**
 * The channel check (reconciliation) in the user's words: what was verified,
 * what is missing or uncertain, and why the archive may be read-only.
 */

export type Check = {
  access?: string;
  head_seq?: number;
  read_only?: string | null;
  replay_applied?: number;
  resolved_operations?: number;
  still_ambiguous?: number;
  copies_checked?: number;
  copies_recorded?: number;
  copies_available?: number;
  copies_unknown?: number;
  copies_missing?: number;
  copies_inaccessible?: number;
  blobs?: number;
  blobs_verified?: number;
  pending_operations?: number;
  orphan_data?: number;
  unresolved_events?: number;
};

const readOnlyReasons: Record<string, string> = {
  UnknownProtocol: 'il canale contiene modifiche di una versione più recente di GramVault',
  EventFork: 'sul canale ci sono due versioni diverse della stessa modifica',
  EventGap: 'manca una modifica nella cronologia del canale',
  WriterMismatch: 'un altro PC risulta scrivere su questo archivio',
  InsufficientPermissions: 'l’account non ha più i permessi per scrivere sul canale',
};

const plural = (count: number, one: string, many: string) => (count === 1 ? `1 ${one}` : `${count} ${many}`);

/** What the check found that the user should know about, one phrase each. */
export function checkProblems(result: unknown): string[] {
  const check = (result ?? {}) as Check;
  const problems: string[] = [];
  if (check.access === 'Denied') problems.push('permesso di scrittura perso: le modifiche restano in coda');
  if (check.access === 'Unreachable') problems.push('canale non raggiungibile');
  if (check.read_only) problems.push(`l’archivio è in sola lettura: ${readOnlyReasons[check.read_only] ?? check.read_only}`);
  if (check.copies_missing) problems.push(`${plural(check.copies_missing, 'file non si trova', 'file non si trovano')} più sul canale`);
  if (check.copies_inaccessible) problems.push(`${plural(check.copies_inaccessible, 'file non è accessibile', 'file non sono accessibili')} sul canale`);
  if (check.still_ambiguous) problems.push(plural(check.still_ambiguous, 'invio resta incerto', 'invii restano incerti'));
  if (check.unresolved_events) problems.push(plural(check.unresolved_events, 'modifica del canale non si può ancora applicare', 'modifiche del canale non si possono ancora applicare'));
  return problems;
}

type Row = { label: string; value: string; bad?: boolean };

function rows(check: Check): Row[] {
  const n = (value: number | undefined) => value ?? 0;
  const list: Row[] = [
    {
      label: 'Accesso al canale',
      value: check.access === 'Denied' ? 'permesso di scrittura perso' : check.access === 'Unreachable' ? 'non raggiungibile' : 'consentito',
      bad: !!check.access && check.access !== 'Ok',
    },
    {
      label: 'Scrittura',
      value: check.read_only ? `sola lettura: ${readOnlyReasons[check.read_only] ?? check.read_only}` : 'consentita',
      bad: !!check.read_only,
    },
    { label: 'Modifiche confermate', value: `${n(check.head_seq)}, l’ultima verificata sul canale` },
  ];
  if (n(check.replay_applied)) list.push({ label: 'Arrivate dal canale', value: `${check.replay_applied}, applicate ora` });
  const copies = [`${n(check.copies_available)} disponibili`];
  if (n(check.copies_unknown)) copies.push(`${check.copies_unknown} non ancora controllati`);
  if (n(check.copies_missing)) copies.push(`${check.copies_missing} mancanti`);
  if (n(check.copies_inaccessible)) copies.push(`${check.copies_inaccessible} non accessibili`);
  list.push({
    label: 'File sul canale',
    value: `${copies.join(' · ')}${n(check.copies_checked) ? ` (${plural(n(check.copies_checked), 'ricontrollato', 'ricontrollati')} ora)` : ''}`,
    bad: n(check.copies_missing) + n(check.copies_inaccessible) > 0,
  });
  list.push({
    label: 'Verificati per contenuto',
    value: `${n(check.blobs_verified)} su ${n(check.blobs)}: letti per intero e confrontati con l’impronta SHA-256`,
  });
  list.push({ label: 'Modifiche in coda', value: `${n(check.pending_operations)}` });
  list.push({
    label: 'Invii incerti',
    value: n(check.still_ambiguous) ? `${check.still_ambiguous} da chiarire${n(check.resolved_operations) ? `, ${check.resolved_operations} risolti ora` : ''}`
      : n(check.resolved_operations) ? `nessuno, ${check.resolved_operations} risolti ora` : 'nessuno',
    bad: n(check.still_ambiguous) > 0,
  });
  if (n(check.unresolved_events)) list.push({ label: 'Modifiche non applicabili', value: `${check.unresolved_events}`, bad: true });
  if (n(check.copies_recorded)) list.push({ label: 'Copie doppie trovate', value: `${check.copies_recorded}: stesso file inviato due volte, ora usate come copie di riserva` });
  if (n(check.orphan_data)) list.push({ label: 'File caricati senza modifica', value: `${check.orphan_data}: restano sul canale, non entrano nell’archivio` });
  return list;
}

/** The check as labelled rows; problems in red. */
export function CheckReport({ result }: { result: unknown }) {
  return <dl className="check-report">
    {rows((result ?? {}) as Check).map((row) => <div key={row.label} data-bad={row.bad || undefined}>
      <dt>{row.label}</dt><dd>{row.value}</dd>
    </div>)}
  </dl>;
}
