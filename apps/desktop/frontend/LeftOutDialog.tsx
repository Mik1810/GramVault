import { Check, GitMerge, Loader2, TriangleAlert } from 'lucide-react';
import { FolderIcon } from './FolderIcon';
import { useMemo, useState } from 'react';
import { FileArt, FileGroups, FilesWindow, drawnOf, useGroups } from './FilesWindow';
import { t } from './i18n';
import { en } from './i18n/locales/en';
import { allSelected, chosen, initialSelection, leftOutGroups, leftOutRows, selectable, toggleAll, type LeftOutEntry, type LeftOutGroup, type LeftOutRow } from './leftOut';
import { useLeftOutPictures } from './usePictures';

/** Why a change cannot be made again, in the current language. */
export function reasonText(reason: string): string {
  return reason in en.leftOut.reasons ? t(`leftOut.reasons.${reason as keyof typeof en.leftOut.reasons}`) : reason;
}

const nameOf = (entry: LeftOutEntry) => entry.name ?? t('transfers.item');
const targetOf = (entry: LeftOutEntry) => (entry.to === '' ? t('leftOut.root') : entry.to);

/** The name, and the new one or the folder it goes to. */
function Label({ entry }: { entry: LeftOutEntry }) {
  return entry.to === null ? nameOf(entry) : <>{nameOf(entry)}<span className="left-out-to"> → </span>{targetOf(entry)}</>;
}

/**
 * STORAGE-03, phase 3: the changes of this PC that a realignment left out,
 * to put back as new operations, in the same window as the import from the
 * Saved Messages. Everything that can be made again starts ticked, except
 * what the other PC changed too; what cannot is last, with its reason.
 * Closing keeps the list in Transfers for a week.
 */
export function LeftOutDialog({ entries, vault, close, apply }: {
  /** Null while the list is read. */
  entries: LeftOutEntry[] | null;
  /** The open archive, to ask Telegram for the pictures of its files. */
  vault?: string;
  close: () => void;
  apply: (operations: string[]) => void;
}) {
  const rows = useMemo(() => leftOutRows(entries ?? []), [entries]);
  const groups = useMemo(() => leftOutGroups(rows), [rows]);
  const [picked, setPicked] = useState<Set<string> | null>(null);
  const [grid, setGrid] = useState(false);
  // The first list read decides what starts ticked.
  const selected = picked ?? initialSelection(rows);
  const view = useGroups<LeftOutRow, LeftOutGroup>(groups, grid);
  const pictureOf = useLeftOutPictures(drawnOf(view).map((row) => row.entry), vault);
  const count = chosen(rows, selected).length;
  const pick = (operations: string[], on: boolean) => setPicked(toggleAll(rows, selected, operations, on));

  const art = (entry: LeftOutEntry) => entry.directory || entry.kind === 'folder' ? <FolderIcon className="left-out-folder" />
    : <FileArt picture={pictureOf(entry)} name={nameOf(entry)} />;
  const told = ({ entry, blocked }: LeftOutRow) => blocked ? reasonText(blocked) : t(`leftOut.kinds.${entry.kind}`);
  const titleOf = (entry: LeftOutEntry) => entry.to === null ? nameOf(entry) : `${nameOf(entry)} → ${targetOf(entry)}`;
  const row = (item: LeftOutRow) => {
    const { entry, blocked } = item;
    return <li key={entry.operation}>
      <label className="files-row left-out-row" data-off={blocked ? '' : undefined} style={{ height: view.shape.line }}>
        {blocked ? <TriangleAlert aria-hidden="true" />
          : <input type="checkbox" checked={selected.has(entry.operation)} onChange={(event) => pick([entry.operation], event.target.checked)} />}
        <span className="files-art">{art(entry)}</span>
        <span className="files-text"><span className="files-name" title={titleOf(entry)}><Label entry={entry} /></span>
          {!blocked && entry.state === 'changed' && <span className="hint">{t('leftOut.both')}</span>}</span>
        <span className="hint files-state files-change">{told(item)}</span>
      </label>
    </li>;
  };
  const tile = (item: LeftOutRow) => {
    const { entry, blocked } = item;
    const on = !blocked && selected.has(entry.operation);
    return <li key={entry.operation}>
      <button type="button" className="files-tile" aria-pressed={on} disabled={!!blocked} title={`${titleOf(entry)}\n${told(item)}`} onClick={() => pick([entry.operation], !on)}>
        <span className="files-cover">{art(entry)}
          {!blocked && <span className="saved-check"><Check aria-hidden="true" /></span>}
          {!blocked && entry.state === 'changed' && <span className="files-badge">{t('leftOut.bothShort')}</span>}</span>
        <span className="files-under"><Label entry={entry} /></span>
        <span className="hint files-under files-change">{told(item)}</span>
      </button>
    </li>;
  };
  const heading = ({ kind, folder, path, files }: LeftOutGroup) => {
    if (kind === 'blocked') return <span>{t('leftOut.blocked')}</span>;
    const mine = [...(folder ? [folder.operation] : []), ...files.map((file) => file.entry.operation)];
    // A folder is ticked when it is made again, whatever goes into it.
    const on = folder ? selected.has(folder.operation) : mine.every((operation) => selected.has(operation));
    return <label>
      <input type="checkbox" checked={on} onChange={() => pick(mine, !on)} />
      {folder && <FolderIcon className="left-out-folder" />}
      <span className="files-under">{folder ? path.join(' / ') : t('leftOut.others')}</span>
      {folder && <span className="hint">{t(folder.state === 'changed' ? 'leftOut.both' : 'leftOut.kinds.folder')}</span>}
    </label>;
  };

  return <FilesWindow icon={<GitMerge aria-hidden="true" />} title={t('leftOut.title')} text={t('leftOut.text')}
    grid={grid} setGrid={setGrid} close={close} submit={() => { if (count) apply(chosen(rows, selected)); }}>
    <div className="saved-all">
      <label><input type="checkbox" checked={allSelected(rows, selected)} disabled={selectable(rows).length === 0}
        onChange={(event) => setPicked(event.target.checked ? new Set(selectable(rows)) : new Set())} />{t('leftOut.selectAll')}</label>
    </div>
    <FileGroups<LeftOutRow, LeftOutGroup> view={view} item={grid ? tile : row} heading={heading}>
      {entries === null && <p className="files-note hint"><Loader2 className="spinning" aria-hidden="true" />{t('leftOut.reading')}</p>}
    </FileGroups>
    <div className="files-foot"><div className="files-actions">
      <span className="hint">{t('leftOut.keep')}</span>
      <button type="button" className="action" onClick={close}>{t('common.close')}</button>
      <button className="action primary" disabled={count === 0}>{t('leftOut.apply', { count })}</button>
    </div></div>
  </FilesWindow>;
}
