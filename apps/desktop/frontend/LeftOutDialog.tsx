import { File, Folder, FilePlus2, GitMerge, Loader2, MoveRight, Pencil, RotateCcw, Trash2, CircleHelp } from 'lucide-react';
import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { t } from './i18n';
import { en } from './i18n/locales/en';
import { allSelected, chosen, initialSelection, leftOutRows, selectable, toggle, type LeftOutEntry, type LeftOutKind } from './leftOut';

const icons: Record<LeftOutKind, typeof File> = {
  folder: Folder, upload: File, version: FilePlus2, restore_version: RotateCcw, rename: Pencil, move: MoveRight, trash: Trash2, restore: RotateCcw, other: CircleHelp,
};

/** Why a change cannot be made again, in the current language. */
export function reasonText(reason: string): string {
  return reason in en.leftOut.reasons ? t(`leftOut.reasons.${reason as keyof typeof en.leftOut.reasons}`) : reason;
}

function label(entry: LeftOutEntry): string {
  const name = entry.name ?? t('transfers.item');
  if (entry.to === null) return name;
  return `${name} → ${entry.to === '' ? t('leftOut.root') : entry.to}`;
}

/**
 * STORAGE-03, phase 3: the changes of this PC that a realignment left out,
 * to put back as new operations. Everything that can be made again starts
 * ticked, except what the other PC changed too; what cannot is greyed out
 * with its reason. Closing keeps the list in Transfers for a week.
 */
export function LeftOutDialog({ entries, close, apply }: {
  /** Null while the list is read. */
  entries: LeftOutEntry[] | null;
  close: () => void;
  apply: (operations: string[]) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const rows = useMemo(() => leftOutRows(entries ?? []), [entries]);
  const [picked, setPicked] = useState<Set<string> | null>(null);
  // The first list read decides what starts ticked.
  const selected = picked ?? initialSelection(rows);
  useLayoutEffect(() => {
    const element = dialog.current!;
    const opener = document.activeElement;
    element.showModal();
    return () => {
      element.close();
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, []);
  const all = allSelected(rows, selected);
  const count = chosen(rows, selected).length;
  return <dialog ref={dialog} className="dialog-backdrop archive-dialog-shell" aria-labelledby="left-out-title"
    onCancel={(event) => { event.preventDefault(); close(); }}
    onPointerDown={(event) => { if (event.target === event.currentTarget) close(); }}>
    <form className="dialog left-out-dialog" onSubmit={(event) => { event.preventDefault(); if (count) apply(chosen(rows, selected)); }}>
      <h2 id="left-out-title"><GitMerge aria-hidden="true" />{t('leftOut.title')}</h2>
      <p className="left-out-text">{t('leftOut.text')}</p>
      {entries === null ? <p className="hint left-out-reading"><Loader2 className="spinning" aria-hidden="true" />{t('leftOut.reading')}</p>
        : <div className="left-out-box">
          <label className="left-out-all">
            <input type="checkbox" checked={all} disabled={selectable(rows).length === 0}
              onChange={(event) => setPicked(event.target.checked ? new Set(selectable(rows)) : new Set())} />
            <span>{t('leftOut.selectAll')}</span><span className="hint">{t('leftOut.count', { count: selectable(rows).length })}</span>
          </label>
          <ul className="left-out-list">
            {rows.map(({ entry, depth, blocked }) => {
              const Icon = icons[entry.kind] ?? CircleHelp;
              return <li key={entry.operation}>
                <label style={{ paddingLeft: 10 + depth * 24 }} data-blocked={blocked ? '' : undefined}>
                  <input type="checkbox" checked={!blocked && selected.has(entry.operation)} disabled={!!blocked}
                    onChange={(event) => setPicked(toggle(rows, selected, entry.operation, event.target.checked))} />
                  <Icon aria-hidden="true" className={entry.kind === 'folder' ? 'folder' : undefined} />
                  <span className="left-out-name">
                    <span title={label(entry)}>{label(entry)}</span>
                    {blocked && <span className="hint">{reasonText(blocked)}</span>}
                  </span>
                  <span className="hint">{t(`leftOut.kinds.${entry.kind}`)}</span>
                </label>
              </li>;
            })}
          </ul>
        </div>}
      <p className="hint">{t('leftOut.closeHint')}</p>
      <div className="dialog-actions">
        <button type="button" className="action" onClick={close}>{t('leftOut.leave')}</button>
        <button className="action primary" disabled={count === 0}>{t('leftOut.apply', { count })}</button>
      </div>
    </form>
  </dialog>;
}
