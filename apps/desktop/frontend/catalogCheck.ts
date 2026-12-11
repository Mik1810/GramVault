/**
 * The local catalog check (FEAT-02) as the backend reports it, reduced to
 * what Settings shows: totals and one row per kind of problem.
 */

export type CatalogFinding = { code: string; bad: boolean; count: number; examples: string[] };

export type CatalogCheck = {
  ok: boolean;
  folders: number;
  files: number;
  versions: number;
  events: number;
  cached: number;
  findings: CatalogFinding[];
};

const number = (value: unknown) => (typeof value === 'number' && Number.isFinite(value) ? value : 0);

/** The check result in a shape the report can rely on; unknown fields become zero. */
export function readCatalogCheck(result: unknown): CatalogCheck {
  const raw = (result ?? {}) as Record<string, unknown>;
  const findings = Array.isArray(raw.findings) ? raw.findings as Record<string, unknown>[] : [];
  return {
    ok: raw.ok !== false,
    folders: number(raw.folders),
    files: number(raw.files),
    versions: number(raw.versions),
    events: number(raw.events),
    cached: number(raw.cached),
    findings: findings.map((finding) => ({
      code: String(finding.code ?? ''),
      bad: finding.severity === 'error',
      count: number(finding.count),
      examples: Array.isArray(finding.examples) ? finding.examples.map(String) : [],
    })),
  };
}

/** A problem's count and the first examples, as one line. */
export function findingValue(finding: CatalogFinding, format: (value: number) => string): string {
  const examples = finding.examples.length ? ` · ${finding.examples.join(', ')}${finding.count > finding.examples.length ? '…' : ''}` : '';
  return `${format(finding.count)}${examples}`;
}
