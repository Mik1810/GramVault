import { invoke } from '@tauri-apps/api/core';
import { ChevronRight, FolderPlus, FolderSync, Loader2 } from 'lucide-react';
import { Fragment, useEffect, useRef, useState } from 'react';
import { ContextMenu } from './ContextMenu';
import { FilesWindow } from './FilesWindow';
import { useI18n } from './i18n';
import { errorText, toUserError, type UserError } from './i18n/errors';
import { NoticeToast } from './NoticeToast';
import { FolderIcon } from './FolderIcon';
import { OWN_FOLDERS, isOwnFolder } from './savedFiles';

export type ArchiveFolder = { id: string; name: string; empty?: boolean };
/** Folders that can be made in the window that chooses one. */
export type NewFolders = {
  /** Those made so far: the archive has them only once they are on the channel. */
  made: readonly (ArchiveFolder & { parentId: string })[];
  /** Rejects with the reason, when there is one. */
  create: (parentId: string, name: string) => Promise<ArchiveFolder>;
};
type Source = { account: string; vault: string };

/**
 * A folder of the open archive, one level at a time: a click goes into a
 * folder, the path above goes back, and the button says which one is chosen.
 */
export function ArchivePicker({ vault, start, choose, close, making }: {
  vault: string;
  /** Where it opens, from the top of the archive; empty for the top. */
  start: ArchiveFolder[];
  /** The folders from the top of the archive, itself included. */
  choose: (path: ArchiveFolder[]) => void;
  close: () => void;
  making?: NewFolders;
}) {
  const { t } = useI18n();
  const [source, setSource] = useState<Source | null>(null);
  const [path, setPath] = useState<ArchiveFolder[]>(start);
  const [folders, setFolders] = useState<ArchiveFolder[] | null>(null);
  // Why nothing was read; `closed` hides the notice only.
  const [failed, setFailed] = useState<{ error: UserError; closed: boolean } | null>(null);
  const [attempt, setAttempt] = useState(0);
  // The name of the folder to make, while it is typed.
  const [name, setName] = useState<string | null>(null);
  const [wrong, setWrong] = useState('');
  const [creating, setCreating] = useState(false);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const body = useRef<HTMLDivElement>(null);
  const made = useRef(making?.made);
  made.current = making?.made;
  const current = path.at(-1)?.id;

  useEffect(() => {
    let live = true;
    setFolders(null);
    setFailed(null);
    setName(null);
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
        const page: { entries: ArchiveFolder[]; next: string | null } = await invoke('catalog_folders', { request: { source: from, parent: current, cursor, first: OWN_FOLDERS } });
        found.push(...page.entries);
        cursor = page.next;
      } while (cursor && live);
      if (live) setFolders(found);
    })().catch((reason) => {
      if (!live) return;
      // Just made, and not in the archive yet: only others made in it.
      if (made.current?.some((folder) => folder.id === current)) setFolders([]);
      else setFailed({ error: toUserError(reason), closed: false });
    });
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

  const here = path.at(-1)?.name ?? t('sync.archive');
  const shown = folders && [...folders, ...(making?.made ?? []).filter((folder) => folder.parentId === current && !folders.some((known) => known.id === folder.id))];
  const startName = () => { setWrong(''); setName(t('commands.newFolder')); };
  function create() {
    if (!making || !current || creating || name === null) return;
    const text = name.trim();
    if (!text) { setWrong(t('errors.name_invalid')); return; }
    setCreating(true);
    making.create(current, text).then((folder) => {
      setName(null);
      setPath([...path, folder]);
    }, (reason) => setWrong(reason ? errorText(toUserError(reason)) : t('sync.pick.notMade'))).finally(() => setCreating(false));
  }
  return <FilesWindow icon={<FolderSync aria-hidden="true" />} title={t('sync.pick.title')} narrow close={close} submit={() => { if (folders && name === null) choose(path); }}
    notice={failed && !failed.closed && <NoticeToast failed message={t('sync.pick.notRead', { error: errorText(failed.error) })} error={failed.error} close={() => setFailed({ ...failed, closed: true })} />}>
    <nav className="pick-path" aria-label={t('sync.pick.title')}>{path.map((folder, index) => <Fragment key={folder.id}>
      {index > 0 && <ChevronRight aria-hidden="true" />}
      <button type="button" title={folder.name} aria-current={index === path.length - 1 || undefined} onClick={() => setPath(path.slice(0, index + 1))}>{folder.name}</button>
    </Fragment>)}</nav>
    <div className="files-body" ref={body} tabIndex={-1} onContextMenu={(event) => {
      if (!making || !folders || event.target instanceof HTMLInputElement) return;
      event.preventDefault();
      setMenu({ x: event.clientX, y: event.clientY });
    }}>
      {name !== null && <>
        <div className="pick-new"><FolderIcon className="pick-folder" empty />
          <input type="text" autoFocus value={name} disabled={creating} spellCheck={false} aria-label={t('commands.newFolderLabel')} aria-invalid={!!wrong || undefined}
            onFocus={(event) => event.target.select()} onChange={(event) => { setWrong(''); setName(event.target.value); }}
            onKeyDown={(event) => {
              if (event.key === 'Enter') { event.preventDefault(); create(); }
              // Only the name, not the window.
              if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); if (!creating) setName(null); }
            }} />
          <button type="button" className="action" disabled={creating} onClick={create}>{t('commands.create')}</button></div>
        {wrong && <p className="pick-wrong" role="alert">{wrong}</p>}
      </>}
      {shown && shown.length > 0 && <ul className="pick-folders">{shown.map((folder) => <li key={folder.id}>
        <button type="button" title={folder.name} onClick={() => setPath([...path, { id: folder.id, name: folder.name }])}><FolderIcon className="pick-folder" saved={isOwnFolder({ name: folder.name, parentId: path.length === 1 ? 'top' : null }, 'top')} empty={folder.empty} /><span>{folder.name}</span><ChevronRight aria-hidden="true" /></button></li>)}</ul>}
      {shown?.length === 0 && name === null && <p className="files-note hint">{t('sync.pick.empty')}</p>}
      {!folders && (failed ? <p className="files-note"><button type="button" className="link" onClick={() => setAttempt((value) => value + 1)}>{t('common.retry')}</button></p>
        : <p className="files-note hint"><Loader2 className="spinning" aria-hidden="true" />{t('sync.loading')}</p>)}
    </div>
    <div className="files-foot"><div className="files-actions">
      {making && <button type="button" className="action pick-make" disabled={!folders || name !== null} onClick={startName}><FolderPlus aria-hidden="true" />{t('commands.newFolder')}</button>}
      <button type="button" className="action" onClick={close}>{t('common.cancel')}</button>
      <button className="action primary pick-choose" disabled={!folders || name !== null}>{t('sync.pick.choose', { name: here })}</button>
    </div></div>
    {menu && <ContextMenu label={t('sync.pick.title')} x={menu.x} y={menu.y} close={() => setMenu(null)}
      items={[{ label: t('commands.newFolder'), disabled: name !== null, run: startName }]} />}
  </FilesWindow>;
}
