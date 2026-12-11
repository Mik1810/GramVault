/**
 * The channel check (reconciliation) in the user's words: what was verified,
 * what is missing or uncertain, and why the archive may be read-only.
 */
import { findingValue, readCatalogCheck } from './catalogCheck';
import { numberFormat, t } from './i18n';
import { en } from './i18n/locales/en';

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

/** Why the archive is read-only, in the current language; an unknown reason keeps its code. */
function readOnlyReason(reason: string): string {
  return reason in en.check.readOnly ? t(`check.readOnly.${reason as keyof typeof en.check.readOnly}`) : reason;
}

/** What the check found that the user should know about, one phrase each. */
export function checkProblems(result: unknown): string[] {
  const check = (result ?? {}) as Check;
  const problems: string[] = [];
  if (check.access === 'Denied') problems.push(t('check.denied'));
  if (check.access === 'Unreachable') problems.push(t('check.unreachable'));
  if (check.read_only) problems.push(t('check.readOnlyProblem', { reason: readOnlyReason(check.read_only) }));
  if (check.copies_missing) problems.push(t('check.missing', { count: check.copies_missing }));
  if (check.copies_inaccessible) problems.push(t('check.inaccessible', { count: check.copies_inaccessible }));
  if (check.still_ambiguous) problems.push(t('check.ambiguous', { count: check.still_ambiguous }));
  if (check.unresolved_events) problems.push(t('check.unresolved', { count: check.unresolved_events }));
  return problems;
}

type Row = { label: string; value: string; bad?: boolean };

const count = numberFormat();

function rows(check: Check): Row[] {
  const n = (value: number | undefined) => value ?? 0;
  const list: Row[] = [
    {
      label: t('check.access'),
      value: check.access === 'Denied' ? t('check.accessDenied') : check.access === 'Unreachable' ? t('check.accessUnreachable') : t('check.allowed'),
      bad: !!check.access && check.access !== 'Ok',
    },
    {
      label: t('check.writing'),
      value: check.read_only ? t('check.readOnlyValue', { reason: readOnlyReason(check.read_only) }) : t('check.allowed'),
      bad: !!check.read_only,
    },
    { label: t('check.confirmed'), value: t('check.confirmedValue', { count: n(check.head_seq) }) },
  ];
  if (n(check.replay_applied)) list.push({ label: t('check.arrived'), value: t('check.arrivedValue', { count: n(check.replay_applied) }) });
  const copies = [t('check.available', { count: n(check.copies_available) })];
  if (n(check.copies_unknown)) copies.push(t('check.unchecked', { count: n(check.copies_unknown) }));
  if (n(check.copies_missing)) copies.push(t('check.missingCount', { count: n(check.copies_missing) }));
  if (n(check.copies_inaccessible)) copies.push(t('check.inaccessibleCount', { count: n(check.copies_inaccessible) }));
  list.push({
    label: t('check.files'),
    value: [copies.join(' · '), n(check.copies_checked) ? t('check.rechecked', { count: n(check.copies_checked) }) : ''].filter(Boolean).join(' '),
    bad: n(check.copies_missing) + n(check.copies_inaccessible) > 0,
  });
  list.push({ label: t('check.verified'), value: t('check.verifiedValue', { done: n(check.blobs_verified), total: n(check.blobs) }) });
  list.push({ label: t('check.queued'), value: count.format(n(check.pending_operations)) });
  list.push({
    label: t('check.uncertain'),
    value: n(check.still_ambiguous)
      ? (n(check.resolved_operations) ? t('check.uncertainResolved', { count: n(check.still_ambiguous), resolved: n(check.resolved_operations) }) : t('check.uncertainValue', { count: n(check.still_ambiguous) }))
      : n(check.resolved_operations) ? t('check.noneResolved', { resolved: n(check.resolved_operations) }) : t('check.none'),
    bad: n(check.still_ambiguous) > 0,
  });
  if (n(check.unresolved_events)) list.push({ label: t('check.unapplied'), value: count.format(n(check.unresolved_events)), bad: true });
  if (n(check.copies_recorded)) list.push({ label: t('check.doubles'), value: t('check.doublesValue', { count: n(check.copies_recorded) }) });
  if (n(check.orphan_data)) list.push({ label: t('check.orphans'), value: t('check.orphansValue', { count: n(check.orphan_data) }) });
  return list;
}

function Rows({ list }: { list: Row[] }) {
  return <dl className="check-report">
    {list.map((row) => <div key={row.label} data-bad={row.bad || undefined}>
      <dt>{row.label}</dt><dd>{row.value}</dd>
    </div>)}
  </dl>;
}

/** The check as labelled rows; problems in red. */
export function CheckReport({ result }: { result: unknown }) {
  return <Rows list={rows((result ?? {}) as Check)} />;
}

/** A problem of the catalog check in the current language; an unknown one keeps its code. */
function problemLabel(code: string): string {
  return code in en.fsck.problems ? t(`fsck.problems.${code as keyof typeof en.fsck.problems}`) : code;
}

/** What the catalog check found, one phrase each. */
export function catalogProblems(result: unknown): string[] {
  return readCatalogCheck(result).findings.map((finding) => problemLabel(finding.code));
}

/** The catalog check: totals, then each kind of problem; errors in red. */
export function CatalogCheckReport({ result }: { result: unknown }) {
  const check = readCatalogCheck(result);
  return <Rows list={[
    {
      label: t('fsck.tree'),
      value: t('fsck.treeValue', { folders: count.format(check.folders), files: count.format(check.files), versions: count.format(check.versions) }),
    },
    { label: t('fsck.history'), value: t('fsck.historyValue', { count: check.events }) },
    { label: t('fsck.cached'), value: count.format(check.cached) },
    ...check.findings.map((finding) => ({
      label: problemLabel(finding.code), value: findingValue(finding, (value) => count.format(value)), bad: finding.bad,
    })),
  ]} />;
}
