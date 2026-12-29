import { invoke } from '@tauri-apps/api/core';
import { ArrowDown, FolderSync } from 'lucide-react';
import { FolderIcon } from './FolderIcon';
import { useEffect, useState } from 'react';
import { ArchivePicker, type ArchiveFolder } from './ArchivePicker';
import { FilesWindow } from './FilesWindow';
import { useI18n } from './i18n';
import { errorText, toUserError, type UserError } from './i18n/errors';
import { NoticeToast } from './NoticeToast';
import { folderName } from './sync';

/** A folder of this PC to sync, and where it goes in the open archive. */
export function AddFolderDialog({ vault, close, added }: { vault: string; close: () => void; added: () => void }) {
  const { t } = useI18n();
  const [source, setSource] = useState('');
  // From the top of the archive; none for a folder of the same name.
  const [target, setTarget] = useState<ArchiveFolder[] | null>(null);
  const [picking, setPicking] = useState(false);
  const [adding, setAdding] = useState(false);
  const [failed, setFailed] = useState<UserError | null>(null);

  useEffect(() => {
    if (!failed) return;
    const timer = window.setTimeout(() => setFailed(null), 5000);
    return () => window.clearTimeout(timer);
  }, [failed]);

  function browse() {
    void invoke<string | null>('pick_folder', { title: t('sync.add.pickerTitle') }).then((picked) => {
      if (picked) { setSource(picked); setFailed(null); }
    }, (reason) => setFailed(toUserError(reason)));
  }
  function add() {
    if (!source || adding) return;
    setAdding(true);
    setFailed(null);
    void invoke<string>('sync_add', { source, target: target?.at(-1)?.id ?? null }).then(added, (reason) => {
      setAdding(false);
      setFailed(toUserError(reason));
    });
  }

  if (picking) return <ArchivePicker vault={vault} start={target ?? []} close={() => setPicking(false)} choose={(path) => { setTarget(path); setPicking(false); }} />;
  const path = (target ? target.map((folder) => folder.name) : [t('sync.archive'), folderName(source)]).join(' / ');
  return <FilesWindow small icon={<FolderSync aria-hidden="true" />} title={t('sync.add.title')} text={t('sync.add.excluded')} locked={adding} close={close} submit={add}
    notice={failed && <NoticeToast failed message={errorText(failed)} error={failed} close={() => setFailed(null)} />}>
    <div className="files-body add-folders">
      <div className="add-folder" data-none={!source || undefined}><FolderIcon />
        <div><span className="hint">{t('sync.add.source')}</span><span className="add-folder-path" title={source || undefined}>{source || t('sync.add.none')}</span></div>
        <button type="button" className="action" disabled={adding} onClick={browse}>{t(source ? 'sync.add.change' : 'sync.add.browse')}</button></div>
      <ArrowDown className="add-arrow" aria-hidden="true" />
      <div className="add-folder" data-none={!source || undefined}><FolderIcon />
        <div><span className="hint">{t('sync.add.target')}</span><span className="add-folder-path" title={source ? path : undefined}>{source ? path : t('sync.add.sameName')}</span></div>
        <button type="button" className="action" disabled={!source || adding} onClick={() => setPicking(true)}>{t('sync.add.change')}</button></div>
    </div>
    <div className="files-foot"><div className="files-actions">
      <button type="button" className="action" disabled={adding} onClick={close}>{t('common.cancel')}</button>
      <button className="action primary" disabled={!source || adding}>{t('sync.add.confirm')}</button>
    </div></div>
  </FilesWindow>;
}
