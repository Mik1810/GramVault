import { GitMerge } from 'lucide-react';
import { t } from './i18n';
import type { Transfer } from './live';
import { RebuildBar } from './RebuildBar';
import type { Rebuild } from './rebuildProgress';
import { detailedKinds, queuedTotal, type Queued } from './forkQueue';

export { queuedTotal, type Queued };

/**
 * « (8 caricamenti, 4 rinomine)»: the kinds present, in a fixed order, only
 * when there is more than one (else it would repeat the total).
 */
export function queuedKinds(queued: Queued): string {
  const present = detailedKinds(queued);
  if (present.length === 0) return '';
  return ` (${present.map(([kind, count]) => t(`fork.kinds.${kind}`, { count })).join(', ')})`;
}

/**
 * STORAGE-03, phase 2: this copy of the archive lost a fork, so it is
 * read-only until it realigns with the channel. The realignment starts only
 * from the button; operations not sent yet are summed up by kind and
 * cancelled with it. While it runs, the card shows the rebuild bar.
 */
export function ForkNotice({ queued, rebuild, transfer, realign }: {
  queued: Queued;
  rebuild: Rebuild | null;
  transfer: Transfer | null;
  realign: () => void;
}) {
  if (rebuild) {
    return <section className="fork-notice" role="status" aria-live="polite">
      <h2><GitMerge aria-hidden="true" />{t('fork.realigning')}</h2>
      <RebuildBar rebuild={rebuild} transfer={transfer} />
    </section>;
  }
  const total = queuedTotal(queued);
  return <section className="fork-notice" aria-labelledby="fork-notice-title">
    <h2 id="fork-notice-title"><GitMerge aria-hidden="true" />{t('fork.title')}</h2>
    <p>{t('fork.text')}</p>
    <p className="hint">
      {total > 0 && <>{t('fork.queued', { count: total, kinds: queuedKinds(queued) })} </>}
      {t('fork.kept')}
    </p>
    <div className="fork-notice-actions">
      <button className="action primary" onClick={realign}>
        {total > 0 ? t('fork.cancelAndRealign', { count: total }) : t('fork.realign')}
      </button>
    </div>
  </section>;
}
