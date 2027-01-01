import { Loader2, Upload } from 'lucide-react';
import { t } from './i18n';
import type { Live } from './live';
import { readingStep, type ReadingImport } from './reading';

function nameOf({ name, more }: ReadingImport): string {
  return more > 0 ? t('reading.more', { name, count: more }) : name;
}

function CancelButton({ one, live }: { one: ReadingImport; live: Live }) {
  return <button type="button" className="action" title={t('reading.cancelTip')}
    onClick={() => void live.send({ command: 'cancel_import', import: one.id })}>{t('reading.cancel')}</button>;
}

/** The box at the bottom right. */
export function ReadingToast({ one, live }: { one: ReadingImport; live: Live }) {
  const title = one.cancelling ? t('reading.cancelling') : t('reading.title', { name: nameOf(one) });
  return <div className="toast" role="status"><div className="reading-toast">
    <strong title={nameOf(one)}>{title}</strong>
    <div className="progress-track" role="progressbar" aria-label={title}><div className="progress-fill indeterminate" /></div>
    <div className="reading-foot">
      <p className="hint">{t(`reading.${readingStep(one)}`, { count: one.files })}</p>
      {!one.cancelling && <CancelButton one={one} live={live} />}
    </div>
  </div></div>;
}

/** The same in Transfers: one row, however many files it has. */
export function ReadingRow({ one, live }: { one: ReadingImport; live: Live }) {
  const step = t(`reading.${readingStep(one)}`, { count: one.files });
  const name = nameOf(one);
  return <li className="transfer-row" data-state="active">
    <span className="transfer-kind" title={t('labels.import_paths')} aria-label={t('labels.import_paths')} role="img"><Upload aria-hidden="true" /></span>
    <div className="transfer-main">
      <div className="transfer-title"><span className="transfer-name" title={name}>{name}</span></div>
      <div className="progress-track" role="progressbar" aria-label={name}><div className="progress-fill indeterminate" /></div>
      <div className="transfer-detail"><Loader2 className="transfer-state spinning" aria-hidden="true" />{one.cancelling ? step : t('reading.row', { step })}</div>
    </div>
    <div className="transfer-side">{!one.cancelling && <CancelButton one={one} live={live} />}</div>
  </li>;
}
