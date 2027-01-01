// The window that lists files to bring into the archive: those of the Saved
// Messages, and what a sync changes. A list or a grid, in groups, with no box
// around it.
import { LayoutGrid, List } from 'lucide-react';
import { Fragment, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { fileIcon } from './fileIcons';
import { GRID_TOP, groupBlocks, groupShape, type FileGroup, type GroupBlock, type GroupShape } from './fileGroups';
import { useI18n } from './i18n';
import type { Picture } from './previews';

export function FilesWindow({ icon, title, text, tools, grid, setGrid, close, submit, small, narrow, outside, locked, notice, children }: {
  icon: ReactNode; title: string; text?: ReactNode;
  /** Beside the title, before the list and the grid: the window is wider for them. */
  tools?: ReactNode;
  /** Whether the files are in a grid, and the choice; without it there are none. */
  grid?: boolean; setGrid?: (grid: boolean) => void;
  close: () => void; submit: () => void;
  /** Only as tall as what it says. */
  small?: boolean;
  /** For a list of names only; its size stays the same. */
  narrow?: boolean;
  /** A click outside closes it: only where nothing chosen would be lost. */
  outside?: boolean;
  /** Something is going on that closing would not stop. */
  locked?: boolean;
  /** At the bottom right, where the others are: those are behind the window. */
  notice?: ReactNode;
  children: ReactNode;
}) {
  const { t } = useI18n();
  // One may be open over another.
  const label = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const element = dialog.current!;
    const opener = document.activeElement;
    element.showModal();
    return () => {
      element.close();
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, []);
  return <dialog ref={dialog} className="dialog-backdrop archive-dialog-shell" aria-labelledby={label}
    // A second Escape would close the dialog whatever onCancel says.
    onKeyDown={(event) => { if (locked && event.key === 'Escape') event.preventDefault(); }}
    onCancel={(event) => { event.preventDefault(); if (!locked) close(); }}
    onPointerDown={(event) => { if (outside && !locked && event.target === event.currentTarget) close(); }}>
    <form className="dialog files-window" data-small={small || undefined} data-narrow={narrow || undefined} data-wide={tools ? '' : undefined} onSubmit={(event) => { event.preventDefault(); submit(); }}>
      <header className="files-head">
        {icon}
        <div><h2 id={label} title={title}>{title}</h2>{text && <p className="hint">{text}</p>}</div>
        {tools}
        {setGrid && <div className="files-views" role="group" aria-label={t('files.view')}>
          <button type="button" aria-pressed={!grid} aria-label={t('files.list')} title={t('files.list')} onClick={() => setGrid(false)}><List aria-hidden="true" /></button>
          <button type="button" aria-pressed={grid} aria-label={t('files.grid')} title={t('files.grid')} onClick={() => setGrid(true)}><LayoutGrid aria-hidden="true" /></button>
        </div>}
      </header>
      {children}
    </form>
    {notice && <div className="toasts">{notice}</div>}
  </dialog>;
}

export type GroupsView<G> = { body: RefObject<HTMLDivElement | null>; groups: readonly G[]; blocks: GroupBlock[]; shape: GroupShape; grid: boolean; text: number; width: number };

/** What of `groups` is in sight; the files drawn are `drawnOf` it. */
export function useGroups<T, G extends FileGroup<T>>(groups: readonly G[], grid: boolean): GroupsView<G> {
  const body = useRef<HTMLDivElement>(null);
  const [seen, setSeen] = useState({ top: 0, height: 600, width: 800, text: 13 });
  useLayoutEffect(() => {
    const element = body.current;
    if (!element) return;
    const update = () => {
      const now = { top: element.scrollTop, height: element.clientHeight, width: element.clientWidth, text: parseFloat(getComputedStyle(document.documentElement).fontSize) };
      setSeen((known) => (known.top === now.top && known.height === now.height && known.width === now.width && known.text === now.text ? known : now));
    };
    update();
    element.addEventListener('scroll', update, { passive: true });
    const resize = new ResizeObserver(update);
    resize.observe(element);
    return () => { element.removeEventListener('scroll', update); resize.disconnect(); };
  }, []);
  const shape = useMemo(() => groupShape(grid, seen.width, seen.text), [grid, seen.width, seen.text]);
  const blocks = useMemo(() => groupBlocks(groups, shape, seen.top, seen.height), [groups, shape, seen.top, seen.height]);
  return { body, groups, blocks, shape, grid, text: seen.text, width: seen.width };
}

export function drawnOf<T>({ groups, blocks }: GroupsView<FileGroup<T>>): T[] {
  return groups.flatMap(({ files }, at) => (blocks[at].near ? files.slice(blocks[at].first, blocks[at].last) : []));
}

/** The list itself: `heading` says what a group is, `item` draws a file. */
export function FileGroups<T, G extends FileGroup<T>>({ view, heading, item, label, children }: {
  view: GroupsView<G>; heading: (group: G) => ReactNode; item: (file: T) => ReactNode; label?: string; children?: ReactNode;
}) {
  const { groups, blocks, shape, grid } = view;
  const near = blocks.map((block, at) => ({ block, group: groups[at] })).filter(({ block }) => block.near);
  const end = blocks.at(-1);
  const drawn = near.at(-1)?.block;
  return <div className="files-body" ref={view.body} tabIndex={label ? 0 : undefined} role={label ? 'region' : undefined} aria-label={label}>
    <div style={{ height: near[0]?.block.top ?? 0 }} />
    {near.map(({ block, group }) => <section key={group.key} style={{ height: block.height }}>
      <div className="files-group" style={{ height: shape.heading - (grid ? GRID_TOP : 0) }}>{heading(group)}</div>
      <ul className={grid ? 'files-grid' : undefined} style={{ paddingTop: block.before, ...(grid ? { gridTemplateColumns: `repeat(${shape.columns}, minmax(0, 1fr))`, gridAutoRows: shape.line } : {}) }}>
        {group.files.slice(block.first, block.last).map((file, at) => <Fragment key={block.first + at}>{item(file)}</Fragment>)}
      </ul>
    </section>)}
    <div style={{ height: end && drawn ? end.top + end.height - drawn.top - drawn.height : 0 }} />
    {children}
  </div>;
}

/** The small picture of a file, or the icon of its type. */
export function FileArt({ picture, name }: { picture: Picture | undefined; name: string }) {
  const src = picture && !picture.none ? picture.src ?? picture.small : undefined;
  return src ? <img className="files-picture" src={src} alt="" draggable={false} /> : <img src={fileIcon(name)} alt="" draggable={false} />;
}
