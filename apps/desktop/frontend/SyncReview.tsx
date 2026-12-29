// What a sync changes, to look at before it starts (#96): the same window as
// the import from the Saved Messages, with the files under their folder.
import { invoke } from '@tauri-apps/api/core';
import { ChevronDown, ChevronRight, FolderSync, Loader2 } from 'lucide-react';
import { useEffect, useMemo, useState, type ReactNode } from 'react';
import { size } from './Explorer';
import { FileArt, FileGroups, FilesWindow, drawnOf, useGroups } from './FilesWindow';
import { useI18n } from './i18n';
import { toUserError, type UserError } from './i18n/errors';
import { pictureKind } from './previews';
import { byFolder, change, folderName, hasChanges, shownFolder, type SyncGroup, type SyncRow, type SyncStatus } from './sync';
import { useSyncPictures } from './usePictures';

/** As many as the desktop process gives at once. */
const BLOCK = 500;

/** Every file of the preview: the first ones at once, then all the others. */
function useFiles(preview: number, total: number, failed: (error: UserError) => void) {
  const [rows, setRows] = useState<SyncRow[]>([]);
  const [done, setDone] = useState(total === 0);
  useEffect(() => {
    if (total === 0) return;
    let live = true;
    void (async () => {
      const all: SyncRow[] = [];
      while (live && all.length < total) {
        const more = await invoke<SyncRow[]>('sync_page', { skipped: false, offset: all.length, limit: BLOCK });
        if (more.length === 0) break;
        const first = all.length === 0;
        all.push(...more);
        if (live && first) setRows([...all]);
      }
      if (live) { setRows(all); setDone(true); }
    })().catch((reason: unknown) => { if (live) failed(toUserError(reason)); });
    return () => { live = false; };
    // `failed` is another function at each draw.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [preview, total]);
  return { rows, done };
}

export function SyncReview({ name, target, status, skipped, confirm, close, failed }: {
  name: string; target: string[] | null; status: SyncStatus;
  /** The list of what is left out. */
  skipped: ReactNode;
  confirm: () => void; close: () => void;
  /** The files were not read: the window is closed, as it would show nothing. */
  failed: (error: UserError) => void;
}) {
  const { t } = useI18n();
  const changes = hasChanges(status);
  const uploads = status.new + status.modified;
  const [grid, setGrid] = useState(false);
  const [more, setMore] = useState(false);
  const { rows, done } = useFiles(status.preview, status.files, (error) => { close(); failed(error); });
  const groups = useMemo(() => byFolder(rows), [rows]);
  const view = useGroups<SyncRow, SyncGroup>(groups, grid);
  const drawn = drawnOf(view).filter((row) => pictureKind(folderName(row.path))).map((row) => row.path);
  const pictureOf = useSyncPictures(drawn, status.preview);

  const summary = !changes ? t('sync.review.nothing')
    : uploads === 0 ? (status.files > 0 ? t('sync.review.relocated', { count: status.files }) : t('sync.review.folders', { count: status.folders }))
      : [status.new > 0 && t('sync.review.newFiles', { count: status.new }), status.modified > 0 && t('sync.review.modifiedFiles', { count: status.modified }),
        status.renamed > 0 && t('sync.review.renamedFiles', { count: status.renamed }), status.moved > 0 && t('sync.review.movedFiles', { count: status.moved }),
        t('sync.review.total', { size: size(String(status.bytes)) })].filter(Boolean).join(', ');

  const state = (row: SyncRow) => t(`sync.changes.${change(row.kind)}`);
  const row = (file: SyncRow) => {
    const own = folderName(file.path);
    return <li className="files-row" style={{ height: view.shape.line }}>
      <span className="files-art"><FileArt picture={pictureOf(file.path)} name={own} /></span>
      <span className="files-text"><span className="files-name" title={shownFolder(file.path)}>{own}</span></span>
      <span className="hint files-size">{file.size === null ? '' : size(String(file.size))}</span>
      <span className="hint files-state files-change">{state(file)}</span>
    </li>;
  };
  const tile = (file: SyncRow) => {
    const own = folderName(file.path);
    return <li>
      <div className="files-tile" title={shownFolder(file.path)}>
        <span className="files-cover"><FileArt picture={pictureOf(file.path)} name={own} />
          {file.kind !== 'new' && <span className="files-badge files-change">{state(file)}</span>}</span>
        <span className="files-under">{own}</span>
        <span className="hint">{file.size === null ? '' : size(String(file.size))}</span>
      </div>
    </li>;
  };

  const Chevron = more ? ChevronDown : ChevronRight;
  return <FilesWindow icon={<FolderSync aria-hidden="true" />} title={t('sync.review.title', { name })} text={summary} small={status.files === 0}
    grid={grid} setGrid={status.files > 0 ? setGrid : undefined} close={close} submit={() => { if (changes) confirm(); }}>
    {status.skipped > 0 && <div className="files-more">
      <button type="button" aria-expanded={more} onClick={() => setMore(!more)}><Chevron aria-hidden="true" />{t('sync.skipped', { count: status.skipped })}</button>
      {more && <div className="files-notes">{skipped}</div>}
    </div>}
    {status.held > 0 && <p className="files-held hint">{t('sync.review.held', { count: status.held })}</p>}
    {status.files > 0 && <FileGroups<SyncRow, SyncGroup> view={view} item={grid ? tile : row} label={t('sync.review.list')}
      heading={(group) => <span className="files-under" title={shownFolder(group.key) || name}>{shownFolder(group.key) || name}</span>}>
      {!done && <p className="files-note hint"><Loader2 className="spinning" aria-hidden="true" />{t('sync.loading')}</p>}
    </FileGroups>}
    <div className="files-foot">
      <div className="files-actions">
        <span className="hint">{changes && target ? t('sync.review.into', { path: [t('sync.archive'), ...target].join(' / ') }) : ''}</span>
        <button type="button" className="action" onClick={close}>{changes ? t('common.cancel') : t('common.close')}</button>
        {changes && <button className="action primary">
          {uploads > 0 ? t('sync.review.upload', { count: uploads }) : status.files > 0 ? t('sync.review.relocate', { count: status.files }) : t('sync.review.create', { count: status.folders })}</button>}
      </div>
    </div>
  </FilesWindow>;
}
