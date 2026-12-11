import assert from 'node:assert/strict';
import test from 'node:test';
import { findingValue, readCatalogCheck } from '../frontend/catalogCheck.ts';

test('the check keeps totals and marks errors, warnings stay plain', () => {
  const check = readCatalogCheck({
    ok: false, errors: 1, warnings: 1, folders: 2, files: 5, versions: 6, events: 9, cached: 3,
    findings: [
      { code: 'file_without_copy', severity: 'error', count: 7, examples: ['a.pdf', 'b.pdf'] },
      { code: 'read_only', severity: 'warning', count: 1, examples: ['event_fork'] },
    ],
  });
  assert.equal(check.ok, false);
  assert.deepEqual([check.folders, check.files, check.versions, check.events, check.cached], [2, 5, 6, 9, 3]);
  assert.deepEqual(check.findings.map((finding) => [finding.code, finding.bad]), [['file_without_copy', true], ['read_only', false]]);
  assert.equal(findingValue(check.findings[0], String), '7 · a.pdf, b.pdf…');
  assert.equal(findingValue(check.findings[1], String), '1 · event_fork');
});

test('a missing or malformed result reads as an empty check', () => {
  for (const result of [null, undefined, {}, { findings: 'x', files: 'many' }]) {
    const check = readCatalogCheck(result);
    assert.equal(check.ok, true);
    assert.equal(check.files, 0);
    assert.deepEqual(check.findings, []);
  }
  assert.equal(findingValue({ code: 'x', bad: false, count: 2, examples: [] }, String), '2');
});
