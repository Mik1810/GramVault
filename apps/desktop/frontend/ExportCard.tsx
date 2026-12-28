import { invoke } from '@tauri-apps/api/core';
import { CheckCircle2, CircleAlert, Clock3, FolderOutput, HardDrive, Loader2 } from 'lucide-react';
import { useEffect } from 'react';
import { exportProblem } from './EditBar';
import { exportStopped, readExport } from './exportResult';
import { exportRow, type ExportItem } from './exportRow';
import { dateFormat, numberFormat, useI18n } from './i18n';
import { errorText } from './i18n/errors';
import { openVault, type Finished, type Live } from './live';
import { shownOutcome } from './toastScope';

const number = numberFormat({ maximumFractionDigits: 0 });
const when = dateFormat({ day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' });
const REFRESH_MS = 1000;
const EXPORT = new Set(['export_vault']);

/** One export going on: where, how much, and how to stop it. */
function Going({ item, live }: { item: ExportItem; live: Live }) {
  const { t } = useI18n();
  const { detail, percent, working } = exportRow(item, live.status?.snapshot?.connection === 'Ready');
  const StateIcon = detail === 'away' ? HardDrive : working ? Loader2 : Clock3;
  return <div className="export-state" role="status">
    <span className="export-path" title={item.folder}>{item.folder}</span>
    {percent !== null && <div className="progress-track" role="progressbar" aria-label={t('settings.export.title')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
      <div className="progress-fill" style={{ width: `${percent}%` }} />
    </div>}
    <div className="settings-row">
      <span className="transfer-detail"><StateIcon className={`transfer-state${working ? ' spinning' : ''}`} aria-hidden="true" />{detail === 'running'
        ? t('settings.export.running', { done: number.format(item.done ?? 0), total: number.format(item.total ?? 0) }) : t(`settings.export.states.${detail}`)}</span>
      <button type="button" className="action" title={t('settings.export.cancelTip')}
        onClick={() => void live.send({ command: 'cancel_export', export: item.id })}>{t('settings.export.cancel')}</button>
    </div>
  </div>;
}

/** How the last export of this archive ended, until GramVault closes. */
function Ended({ item }: { item: Finished }) {
  const { t } = useI18n();
  const result = (item.result ?? {}) as { error?: Finished['error']; folder?: string; at?: string };
  if (exportStopped(item.result)) return <span />;
  const error = item.ok ? result.error : item.error;
  const exported = readExport(item.result);
  const good = !error && exported.complete;
  const text = error ? t('settings.export.failed', { error: errorText(error) })
    : good ? t('settings.export.done', { count: exported.files, date: result.at ? when.format(new Date(result.at)) : '' }) : exportProblem(exported);
  const Icon = good ? CheckCircle2 : CircleAlert;
  return <div className="export-state" role="status">
    {result.folder && <span className="export-path" title={result.folder}>{result.folder}</span>}
    <span className="transfer-detail" data-ended={good ? 'good' : 'bad'}><Icon className="transfer-state" aria-hidden="true" />{text}</span>
  </div>;
}

/** The copy of the whole archive in a folder: started, followed and stopped here. */
export function ExportCard({ live, busy }: { live: Live; busy: boolean }) {
  const { t } = useI18n();
  const vault = openVault(live.status);
  useEffect(() => {
    const read = () => { if (!live.status?.snapshot?.busy) void live.send({ command: 'exports' }); };
    read();
    const timer = window.setInterval(read, REFRESH_MS);
    return () => window.clearInterval(timer);
    // The interval reads the latest state through `live` itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vault]);
  const listing = live.lastOk.exports?.result as { vault_id: string; exports: ExportItem[] } | undefined;
  const going = listing && listing.vault_id === vault ? listing.exports : [];
  const last = shownOutcome(live.results, EXPORT, live.notices?.scope ?? { vault, since: -1 });
  async function choose() {
    const destination = await invoke<string | null>('pick_folder', { title: t('pickers.export') }).catch(() => null);
    if (destination && await live.send({ command: 'export_vault', destination })) void live.send({ command: 'exports' });
  }
  return <section className="settings-card">
    <h2><FolderOutput aria-hidden="true" />{t('settings.export.title')}</h2>
    {going.length ? going.map((item) => <Going key={item.id} item={item} live={live} />) : <>
      <p className="hint">{t('settings.export.hint')}</p>
      <div className="settings-row">
        {last ? <Ended item={last} /> : <span />}
        <button type="button" className="action" disabled={busy} onClick={() => void choose()}>{t('settings.export.choose')}</button>
      </div>
    </>}
  </section>;
}
