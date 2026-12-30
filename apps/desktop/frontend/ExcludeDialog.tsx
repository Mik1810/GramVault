import { invoke } from '@tauri-apps/api/core';
import { FolderPlus, FolderSync, X } from 'lucide-react';
import { FolderIcon } from './FolderIcon';
import { useEffect, useRef, useState } from 'react';
import { FilesWindow } from './FilesWindow';
import { useI18n } from './i18n';
import { errorText, toUserError, type UserError } from './i18n/errors';
import { NoticeToast } from './NoticeToast';
import { folderName, shownExtension, shownFolder, type Exclusions, type SyncFolder } from './sync';

/**
 * The folders and kinds of file left out of a synced folder, in a window as
 * tall as they need. Each change is saved as it is made.
 */
export function ExcludeDialog({ folder, close, saved }: { folder: SyncFolder; close: () => void; saved: (exclude: Exclusions) => void }) {
  const { t } = useI18n();
  const [typed, setTyped] = useState('');
  const [failed, setFailed] = useState<UserError | null>(null);
  const [busy, setBusy] = useState(false);
  const body = useRef<HTMLDivElement>(null);
  const { folders, extensions } = folder.exclude;

  useEffect(() => {
    if (!failed) return;
    const timer = window.setTimeout(() => setFailed(null), 5000);
    return () => window.clearTimeout(timer);
  }, [failed]);

  function change(work: () => Promise<Exclusions | null>, done?: () => void) {
    if (busy) return;
    setBusy(true);
    setFailed(null);
    void work()
      .then(async (next) => {
        if (!next) return;
        saved(await invoke<Exclusions>('sync_set_excluded', { id: folder.id, ...next }));
        done?.();
      })
      .catch((reason) => setFailed(toUserError(reason)))
      .finally(() => setBusy(false));
  }
  const pick = () => change(async () => {
    const picked = await invoke<string | null>('sync_pick_excluded', { id: folder.id, title: t('sync.exclude.pickerTitle') });
    return picked === null ? null : { folders: [...folders, picked], extensions };
  });
  const add = (done?: () => void) => change(async () => ({ folders, extensions: [...extensions, typed] }), () => {
    // Cleared only if nothing else was typed while it was being saved.
    setTyped((now) => now === typed ? '' : now);
    done?.();
  });
  // A kind typed and not added yet is not lost.
  const finish = () => { if (typed.trim()) add(close); else if (!busy) close(); };
  const remove = (name: string, left: Exclusions) => <button type="button" className="exclude-remove" disabled={busy} aria-label={t('sync.exclude.remove', { name })}
    // The button pressed goes away: the keyboard stays in the window.
    onClick={() => change(async () => left, () => body.current?.focus())}><X aria-hidden="true" /></button>;

  // Closed only between saves: reopened during one, it would send the old list.
  return <FilesWindow small icon={<FolderSync aria-hidden="true" />} title={t('sync.exclude.title', { name: folderName(folder.source) })} text={t('sync.exclude.note')}
    locked={busy} close={close} submit={finish}
    notice={failed && <NoticeToast failed message={errorText(failed)} error={failed} close={() => setFailed(null)} />}>
    <div className="files-body exclude-body" ref={body} tabIndex={-1}>
      <div className="exclude-head"><h3>{t('sync.exclude.folders')}</h3>
        <button type="button" className="link" disabled={busy} onClick={pick}><FolderPlus aria-hidden="true" />{t('sync.exclude.choose')}</button></div>
      {folders.length === 0 ? <p className="exclude-none hint">{t('sync.exclude.noFolders')}</p> : <ul className="exclude-folders">
        {folders.map((value) => <li key={value}><FolderIcon /><span title={shownFolder(value)}>{shownFolder(value)}</span>
          {remove(shownFolder(value), { folders: folders.filter((item) => item !== value), extensions })}</li>)}</ul>}
      <div className="exclude-head"><h3>{t('sync.exclude.extensions')}</h3></div>
      {extensions.length === 0 ? <p className="exclude-none hint">{t('sync.exclude.noExtensions')}</p> : <ul className="exclude-kinds">
        {extensions.map((value) => <li key={value}><span title={shownExtension(value)}>{shownExtension(value)}</span>
          {remove(shownExtension(value), { folders, extensions: extensions.filter((item) => item !== value) })}</li>)}</ul>}
    </div>
    <div className="files-foot"><div className="files-actions">
      <span className="exclude-add">
        <input value={typed} spellCheck={false} aria-label={t('sync.exclude.extension')} placeholder={t('sync.exclude.example')} onChange={(event) => setTyped(event.target.value)}
          // Enter adds what was typed; only the button closes the window.
          onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); if (typed.trim()) add(); } }} />
        <button type="button" className="action" disabled={busy || !typed.trim()} onClick={() => add()}>{t('sync.exclude.add')}</button>
      </span>
      <button className="action primary" disabled={busy}>{t('sync.exclude.done')}</button>
    </div></div>
  </FilesWindow>;
}
