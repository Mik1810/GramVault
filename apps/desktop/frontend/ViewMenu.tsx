import { ArrowDown, ArrowUp, Check, LayoutGrid } from 'lucide-react';
import { useCallback, useRef, useState } from 'react';
import type { SortKey } from './catalogPaging';
import { FILE_VIEWS, type FileView } from './fileView';
import { t } from './i18n';
import { Menu } from './Overflow';

const SORTS: SortKey[] = ['name', 'type', 'size', 'uploaded'];

/**
 * List or grid, and the order: the grid has no column headers to click. As
 * with a header, choosing the current order again reverses it.
 */
export function ViewMenu({ view, setView, sortKey, descending, sortBy, disabled }: {
  view: FileView; setView: (view: FileView) => void;
  sortKey?: SortKey; descending: boolean;
  /** Missing where the order cannot change: search results and the trash. */
  sortBy?: (key: SortKey) => void;
  disabled?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const close = useCallback((focus: boolean) => {
    setOpen(false);
    if (focus) anchor.current?.focus();
  }, []);
  const Direction = descending ? ArrowDown : ArrowUp;
  const pick = (act: () => void) => () => { close(true); act(); };
  return <span className="more view-menu">
    <button ref={anchor} className="command" aria-haspopup="menu" aria-expanded={open} disabled={disabled}
      onClick={() => setOpen((value) => !value)}><LayoutGrid aria-hidden="true" />{t('explorer.view.title')}</button>
    {open && <Menu label={t('explorer.view.title')} close={close}>
      {FILE_VIEWS.map((id) => <button key={id} type="button" role="menuitemradio" aria-checked={view === id} onClick={pick(() => setView(id))}>
        <Check aria-hidden="true" />{t(`explorer.view.${id}`)}</button>)}
      {sortBy && <>
        <span className="menu-heading" role="presentation">{t('explorer.view.sort')}</span>
        {SORTS.map((id) => <button key={id} type="button" role="menuitemradio" aria-checked={sortKey === id} onClick={pick(() => sortBy(id))}>
          <Direction aria-hidden="true" />{t(id === 'uploaded' ? 'explorer.view.uploaded' : `explorer.columns.${id}`)}</button>)}
      </>}
    </Menu>}
  </span>;
}
