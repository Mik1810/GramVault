import { useRef } from 'react';
import { megabytes, remaining } from './EditBar';
import { numberFormat, t } from './i18n';
import type { Transfer } from './live';
import { doneOf, emptyTracker, percentOf, secondsLeft, track, type Rebuild, type Tracker } from './rebuildProgress';

const count = numberFormat({ maximumFractionDigits: 0 });

/**
 * The bar of a catalog rebuild from the channel (UI-03): the phase, its
 * percentage when it has a total, and the time left for the long phases
 * (checkpoint and changes), from the speed observed. `bare`, under a page
 * that says what goes on already: without the phase.
 */
export function RebuildBar({ rebuild, transfer, bare = false }: { rebuild: Rebuild; transfer: Transfer | null; bare?: boolean }) {
  const tracker = useRef<Tracker>(emptyTracker);
  const now = performance.now();
  const done = doneOf(rebuild, transfer);
  tracker.current = track(tracker.current, rebuild.phase, done, now);
  const percent = percentOf(done, rebuild.total);
  const timed = rebuild.phase === 'checkpoint' || rebuild.phase === 'events';
  const left = timed ? secondsLeft(tracker.current, rebuild.total, now) : null;
  const detail = rebuild.phase === 'channel' ? t('rebuild.channelHint')
    : rebuild.phase === 'checkpoint' ? t('progress.of', { done: megabytes(done), total: megabytes(rebuild.total) })
      : rebuild.phase === 'history' ? t('rebuild.messages', { count: count.format(rebuild.messages ?? 0) })
        : rebuild.total > 0 ? t('rebuild.changes', { done: count.format(done), total: count.format(rebuild.total) })
          : t('rebuild.noChanges');
  return <div className="progress rebuild-progress">
    {!bare && <div className="progress-head">
      <strong>{t(`rebuild.${rebuild.phase}`)}</strong>
      <span>{percent !== null ? `${percent}%` : ''}</span>
    </div>}
    <div className="progress-track" role="progressbar" aria-label={t(`rebuild.${rebuild.phase}`)}
      aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
      <div className={`progress-fill${percent === null ? ' indeterminate' : ''}`} style={percent === null ? undefined : { width: `${percent}%` }} />
    </div>
    <p className="hint">{[detail, left !== null ? remaining(left) : ''].filter(Boolean).join(' - ')}</p>
  </div>;
}
