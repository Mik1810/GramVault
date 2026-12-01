import { MoreHorizontal } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react';

/**
 * Hides the children of `list` that do not fit in `box`, as File Explorer
 * does: whole items, one at a time, from the end (commands) or from the start
 * (path). Hidden children get `data-overflow` and the caller lists them in a
 * "…" menu that takes `reserve` pixels. Returns how many are hidden.
 */
export function useOverflow(box: RefObject<HTMLElement | null>, list: RefObject<HTMLElement | null>, from: 'start' | 'end', reserve: number): number {
  const [hidden, setHidden] = useState(0);
  const fit = useCallback(() => {
    const outer = box.current, inner = list.current;
    if (!outer || !inner) return;
    const items = Array.from(inner.children) as HTMLElement[];
    for (const item of items) item.removeAttribute('data-overflow');
    const style = getComputedStyle(outer);
    let room = outer.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    const gap = parseFloat(getComputedStyle(inner).columnGap) || 0;
    // Natural widths: an item allowed to shrink (the current folder) is
    // measured as if it had room.
    inner.setAttribute('data-measuring', '');
    const widths = items.map((item) => item.getBoundingClientRect().width);
    inner.removeAttribute('data-measuring');
    const total = widths.reduce((sum, width) => sum + width, 0) + gap * Math.max(0, items.length - 1);
    let count = 0;
    if (total > room + 0.5) {
      room -= reserve;
      const order = from === 'end' ? items.map((_, index) => index) : items.map((_, index) => items.length - 1 - index);
      let used = 0, kept = 0;
      for (const index of order) {
        const width = widths[index] + (kept ? gap : 0);
        // The last item of a path always stays; it shortens with an ellipsis.
        if (used + width > room && !(from === 'start' && kept === 0)) break;
        used += width;
        kept += 1;
      }
      const shown = new Set(order.slice(0, kept));
      // A separator next to the "…" would separate nothing.
      const edge = from === 'end' ? order.slice(0, kept).reverse() : order.slice(0, kept);
      for (const index of edge) {
        if (!items[index].classList.contains('separator')) break;
        shown.delete(index);
      }
      items.forEach((item, index) => {
        if (shown.has(index)) return;
        item.setAttribute('data-overflow', '');
        if (!item.classList.contains('separator')) count += 1;
      });
    }
    setHidden((previous) => (previous === count ? previous : count));
  }, [box, list, from, reserve]);
  // Children change with every render (labels, disabled state): fit again.
  useLayoutEffect(fit);
  useLayoutEffect(() => {
    if (!box.current) return;
    const observer = new ResizeObserver(fit);
    observer.observe(box.current);
    return () => observer.disconnect();
  }, [box, fit]);
  return hidden;
}

/** The "…" button and its menu. `items` renders the entries; `done` closes it. */
export function More({ label, title, className = 'command more-button', items }: { label: string; title?: string; className?: string; items: (done: () => void) => ReactNode }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const close = useCallback((focus: boolean) => {
    setOpen(false);
    if (focus) anchor.current?.focus();
  }, []);
  return <span className="more">
    <button ref={anchor} className={className} aria-label={label} title={title ?? label} aria-haspopup="menu" aria-expanded={open}
      onClick={() => setOpen((value) => !value)}><MoreHorizontal aria-hidden="true" /></button>
    {open && <Menu label={label} close={close}>{items(() => close(false))}</Menu>}
  </span>;
}

function Menu({ label, close, children }: { label: string; close: (focus: boolean) => void; children: ReactNode }) {
  const menu = useRef<HTMLDivElement>(null);
  // Always inside the window: open towards the left when the right edge is near.
  useLayoutEffect(() => {
    const element = menu.current!;
    if (element.getBoundingClientRect().right > window.innerWidth - 8) element.dataset.align = 'end';
    (element.querySelector('button:not(:disabled)') as HTMLElement | null)?.focus();
  }, []);
  useEffect(() => {
    const away = (event: PointerEvent) => {
      if (!menu.current?.parentElement?.contains(event.target as Node)) close(false);
    };
    const blur = () => close(false);
    document.addEventListener('pointerdown', away, true);
    window.addEventListener('blur', blur);
    window.addEventListener('resize', blur);
    return () => {
      document.removeEventListener('pointerdown', away, true);
      window.removeEventListener('blur', blur);
      window.removeEventListener('resize', blur);
    };
  }, [close]);
  const keys = (event: KeyboardEvent) => {
    if (event.key === 'Escape' || event.key === 'Tab') {
      if (event.key === 'Escape') event.preventDefault();
      close(event.key === 'Escape');
      return;
    }
    const step = event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0;
    if (!step && event.key !== 'Home' && event.key !== 'End') return;
    event.preventDefault();
    const entries = Array.from(menu.current!.querySelectorAll<HTMLButtonElement>('button:not(:disabled)'));
    if (!entries.length) return;
    const at = entries.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? entries.length - 1 : (at + step + entries.length) % entries.length;
    entries[next].focus();
  };
  return <div ref={menu} className="more-menu" role="menu" aria-label={label} onKeyDown={keys}>{children}</div>;
}

/**
 * A row of commands. Those that do not fit move, whole and in order, into a
 * "…" menu after the last visible one, with icon and label; disabled ones
 * stay there greyed out.
 */
export function Commands({ label, children }: { label: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const hidden = useOverflow(box, list, 'end', 40);
  return <div className="commands-box" ref={box}>
    <div className="commands" role="toolbar" aria-label={label} ref={list}>{children}</div>
    {hidden > 0 && <More label="Altri comandi" items={(done) => {
      const moved = Array.from(list.current?.children ?? []).filter((item): item is HTMLButtonElement => item instanceof HTMLButtonElement && item.hasAttribute('data-overflow'));
      // Each entry presses the hidden command itself, so it keeps its own handler.
      return moved.map((command, index) => <button key={index} type="button" role="menuitem" disabled={command.disabled}
        className={command.classList.contains('danger') ? 'danger' : undefined} title={command.title || undefined}
        onClick={() => { done(); command.click(); }} dangerouslySetInnerHTML={{ __html: command.innerHTML }} />);
    }} />}
  </div>;
}
