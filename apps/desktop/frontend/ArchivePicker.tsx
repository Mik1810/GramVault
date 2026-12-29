import { invoke } from '@tauri-apps/api/core';
import { ChevronRight, Folder, FolderSync, Loader2 } from 'lucide-react';
import { Fragment, useEffect, useRef, useState } from 'react';
import { FilesWindow } from './FilesWindow';
import { useI18n } from './i18n';
import { errorText, toUserError, type UserError } from './i18n/errors';
import { NoticeToast } from './NoticeToast';

export type ArchiveFolder = { id: string; name: string };
type Source = { account: string; vault: string };

/**
 * A folder of the open archive, one level at a time: a click goes into a
 * folder, the path above goes back, and the button says which one is chosen.
 */
export function ArchivePicker({ vault, start, choose, close }: {
  vault: string;
  /** Where it opens, from the top of the archive; empty for the top. */
  start: ArchiveFolder[];
  /** The folders from the top of the archive, itself included. */
  choose: (path: ArchiveFolder[]) => void;
  close: () => void;
}) {
  const { t } = useI18n();
  const [source, setSource] = useState<Source | null>(null);
  const [path, setPath] = useState<ArchiveFolder[]>(start);
  const [folders, setFolders] = useState<ArchiveFolder[] | null>(null);
  // Why nothing was read; `closed` hides the notice only.
  const [failed, setFailed] = useState<{ error: UserError; closed: boolean } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const body = useRef<HTMLDivElement>(null);
  const current = path.at(-1)?.id;

  useEffect(() => {
    let live = true;
    setFolders(null);
    setFailed(null);
    void (async () => {
      let from = source;
      if (!from) {
        from = (await invoke<Source[]>('catalog_sources')).find((item) => item.vault === vault) ?? null;
        if (!from) throw { code: 'catalog_missing' };
        if (live) setSource(from);
      }
      if (!current) {
        const view = await invoke<{ path: { id: string }[] }>('catalog_view', {
          request: { folder: null, prefix: null, cursor: null, trash: false, sort: 'name', descending: false, source: from },
        });
        // The top is known: this runs again for its folders.
        if (live) setPath([{ id: view.path[0].id, name: t('sync.archive') }]);
        return;
      }
      const found: ArchiveFolder[] = [];
      let cursor: string | null = null;
      do {
        const page: { entries: ArchiveFolder[]; next: string | null } = await invoke('catalog_folders', { request: { source: from, parent: current, cursor } });
        found.push(...page.entries);
        cursor = page.next;
      } while (cursor && live);
      if (live) setFolders(found);
    })().catch((reason) => { if (live) setFailed({ error: toUserError(reason), closed: false }); });
    return () => { live = false; };
    // The source is only kept for the next folders.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vault, current, attempt]);

  useEffect(() => {
    if (!failed || failed.closed) return;
    const timer = window.setTimeout(() => setFailed({ ...failed, closed: true }), 5000);
    return () => window.clearTimeout(timer);
  }, [failed]);

  // The folder pressed is gone: the keyboard goes on from the first inside.
  useEffect(() => {
    if (folders) (body.current?.querySelector<HTMLElement>('button') ?? body.current)?.focus();
  }, [folders]);

  const name = path.at(-1)?.name ?? t('sync.archive');
  return <FilesWindow icon={<FolderSync aria-hidden="true" />} title={t('sync.pick.title')} narrow close={close} submit={() => { if (folders) choose(path); }}
    notice={failed && !failed.closed && <NoticeToast failed message={t('sync.pick.notRead', { error: errorText(failed.error) })} error={failed.error} close={() => setFailed({ ...failed, closed: true })} />}>
    <nav className="pick-path" aria-label={t('sync.pick.title')}>{path.map((folder, index) => <Fragment key={folder.id}>
      {index > 0 && <ChevronRight aria-hidden="true" />}
      <button type="button" title={folder.name} aria-current={index === path.length - 1 || undefined} onClick={() => setPath(path.slice(0, index + 1))}>{folder.name}</button>
    </Fragment>)}</nav>
    <div className="files-body" ref={body} tabIndex={-1}>
      {folders && folders.length > 0 && <ul className="pick-folders">{folders.map((folder) => <li key={folder.id}>
        <button type="button" title={folder.name} onClick={() => setPath([...path, folder])}><Folder className="pick-folder" aria-hidden="true" /><span>{folder.name}</span><ChevronRight aria-hidden="true" /></button></li>)}</ul>}
      {folders?.length === 0 && <p className="files-note hint">{t('sync.pick.empty')}</p>}
      {!folders && (failed ? <p className="files-note"><button type="button" className="link" onClick={() => setAttempt((value) => value + 1)}>{t('common.retry')}</button></p>
        : <p className="files-note hint"><Loader2 className="spinning" aria-hidden="true" />{t('sync.loading')}</p>)}
    </div>
    <div className="files-foot"><div className="files-actions">
      <button type="button" className="action" onClick={close}>{t('common.cancel')}</button>
      <button className="action primary pick-choose" disabled={!folders}>{t('sync.pick.choose', { name })}</button>
    </div></div>
  </FilesWindow>;
}
