import { MoreHorizontal } from 'lucide-react';
import { t } from './i18n';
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

/**
 * Windows-style tooltip for buttons that show only an icon: the element under
 * the pointer with `data-tip` gets its text below it after half a second.
 * The native `title` tooltip of WebView2 comes late or not at all, and the
 * pointer position is read directly so disabled buttons get one too.
 * With `data-tip-at="pointer"` (a grid cell, taller than its icon) it shows
 * next to the pointer.
 */
export function Tooltips() {
  const [tip, setTip] = useState<{ text: string; x: number; y: number; above: number; start: boolean } | null>(null);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let timer = 0;
    let target: Element | null = null;
    const pointer = { x: 0, y: 0 };
    const hide = () => {
      window.clearTimeout(timer);
      target = null;
      setTip(null);
    };
    const move = (event: PointerEvent) => {
      pointer.x = event.clientX;
      pointer.y = event.clientY;
      // Nothing while a button is held: a drag or a selection.
      const found = event.buttons ? null : document.elementFromPoint(event.clientX, event.clientY)?.closest('[data-tip]') ?? null;
      if (found === target) return;
      hide();
      if (!found) return;
      target = found;
      timer = window.setTimeout(() => {
        const rect = found.getBoundingClientRect();
        const text = found.getAttribute('data-tip') ?? '';
        setTip(found.getAttribute('data-tip-at') === 'pointer'
          ? { text, x: pointer.x, y: pointer.y + 20, above: pointer.y - 8, start: true }
          : { text, x: rect.left + rect.width / 2, y: rect.bottom + 6, above: rect.top - 6, start: false });
      }, 500);
    };
    document.addEventListener('pointermove', move);
    document.addEventListener('pointerdown', hide, true);
    document.addEventListener('keydown', hide, true);
    document.addEventListener('scroll', hide, true);
    document.documentElement.addEventListener('pointerleave', hide);
    window.addEventListener('blur', hide);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener('pointermove', move);
      document.removeEventListener('pointerdown', hide, true);
      document.removeEventListener('keydown', hide, true);
      document.removeEventListener('scroll', hide, true);
      document.documentElement.removeEventListener('pointerleave', hide);
      window.removeEventListener('blur', hide);
    };
  }, []);
  // Centred under the button, or from the pointer, but always inside the
  // window: above when there is no room below.
  useLayoutEffect(() => {
    const element = box.current;
    if (!element || !tip) return;
    const width = element.offsetWidth;
    element.style.left = `${Math.min(Math.max(8, tip.start ? tip.x : tip.x - width / 2), window.innerWidth - width - 8)}px`;
    const height = element.offsetHeight;
    element.style.top = `${tip.y + height > window.innerHeight - 8 && tip.above > height + 8 ? tip.above - height : tip.y}px`;
  }, [tip]);
  return tip && tip.text ? <div ref={box} className="tip" role="tooltip" style={{ left: tip.x, top: tip.y }}>{tip.text}</div> : null;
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
    <button ref={anchor} className={className} aria-label={label} data-tip={open ? undefined : title ?? label} aria-haspopup="menu" aria-expanded={open}
      onClick={() => setOpen((value) => !value)}><MoreHorizontal aria-hidden="true" /></button>
    {open && <Menu label={label} close={close}>{items(() => close(false))}</Menu>}
  </span>;
}

export function Menu({ label, close, children, className = 'more-menu' }: {
  label: string;
  close: (focus: boolean) => void;
  children: ReactNode;
  className?: string;
}) {
  const menu = useRef<HTMLDivElement>(null);
  // Always inside the window: open towards the left when the right edge is
  // near, and upwards when there is no room below but there is above.
  useLayoutEffect(() => {
    const element = menu.current!;
    const box = element.getBoundingClientRect();
    if (box.right > window.innerWidth - 8) element.dataset.align = 'end';
    const anchor = element.parentElement?.getBoundingClientRect();
    if (box.bottom > window.innerHeight - 8 && anchor && anchor.top > box.height + 8) element.dataset.side = 'top';
    const first = element.querySelector<HTMLElement>('button[aria-current]:not(:disabled)')
      ?? element.querySelector<HTMLElement>('button:not(:disabled)') ?? element;
    first.focus();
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
      close(true);
      return;
    }
    const step = event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0;
    if (!step && event.key !== 'Home' && event.key !== 'End') return;
    event.preventDefault();
    const entries = Array.from(menu.current!.querySelectorAll<HTMLButtonElement>('button:not(:disabled)'));
    if (!entries.length) return;
    const at = entries.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === 'Home' || (at < 0 && step > 0) ? 0
      : event.key === 'End' || at < 0 ? entries.length - 1 : (at + step + entries.length) % entries.length;
    entries[next].focus();
  };
  return <div ref={menu} className={className} role="menu" aria-label={label} tabIndex={-1} onKeyDown={keys}>{children}</div>;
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
    {hidden > 0 && <More label={t('commands.more')} items={(done) => {
      const moved = Array.from(list.current?.children ?? []).filter((item): item is HTMLButtonElement => item instanceof HTMLButtonElement && item.hasAttribute('data-overflow'));
      // Each entry presses the hidden command itself, so it keeps its own handler.
      return moved.map((command, index) => <button key={index} type="button" role="menuitem" disabled={command.disabled}
        className={command.classList.contains('danger') ? 'danger' : undefined} title={command.title || undefined}
        onClick={() => { done(); command.click(); }} dangerouslySetInnerHTML={{ __html: command.innerHTML }} />);
    }} />}
  </div>;
}
