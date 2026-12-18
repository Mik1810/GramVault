import { useLayoutEffect, useRef, useState } from 'react';
import { nextItem, placeMenu, type MenuItem } from './listMenu';

/**
 * The right-click menu: at the pointer, inside the window. Arrows, Home and
 * End move between items, Enter runs one, Escape, a click elsewhere, a
 * scroll or leaving the window close it.
 */
export function ContextMenu({ x, y, items, label, close }: {
  x: number; y: number; items: MenuItem[]; label: string; close: (restoreFocus: boolean) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState({ left: x, top: y });
  const [active, setActive] = useState(() => nextItem(items, -1, 1));
  const closeRef = useRef(close);
  closeRef.current = close;

  useLayoutEffect(() => {
    const menu = box.current;
    if (!menu) return;
    const { width, height } = menu.getBoundingClientRect();
    setPlace(placeMenu(x, y, width, height, window.innerWidth, window.innerHeight));
  }, [x, y, items.length]);

  useLayoutEffect(() => {
    box.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')[active]?.focus({ preventScroll: true });
  }, [active]);

  useLayoutEffect(() => {
    const outside = (event: Event) => {
      if (!(event.target instanceof Node) || !box.current?.contains(event.target)) closeRef.current(false);
    };
    const leave = () => closeRef.current(false);
    window.addEventListener('pointerdown', outside, true);
    window.addEventListener('wheel', leave, { passive: true });
    window.addEventListener('blur', leave);
    window.addEventListener('resize', leave);
    return () => {
      window.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('wheel', leave);
      window.removeEventListener('blur', leave);
      window.removeEventListener('resize', leave);
    };
  }, []);

  function run(item: MenuItem) {
    if (item.disabled) return;
    close(true);
    item.run();
  }

  return <div ref={box} className="context-menu" role="menu" aria-label={label} style={place}
    onContextMenu={(event) => event.preventDefault()}
    onKeyDown={(event) => {
      let next: number | null = null;
      switch (event.key) {
        case 'ArrowDown': next = nextItem(items, active, 1); break;
        case 'ArrowUp': next = nextItem(items, active, -1); break;
        case 'Home': next = nextItem(items, -1, 1); break;
        case 'End': next = nextItem(items, 0, -1); break;
        case 'Escape': case 'Tab': event.preventDefault(); close(true); return;
        default: return;
      }
      event.preventDefault();
      if (next >= 0) setActive(next);
    }}>
    {items.map((item, index) => <div key={index} role="none" className={item.separator ? 'context-separated' : undefined}>
      <button type="button" role="menuitem" tabIndex={-1} disabled={item.disabled}
        className={item.danger ? 'danger' : undefined} onMouseEnter={() => { if (!item.disabled) setActive(index); }}
        onClick={() => run(item)}>
        <span>{item.label}</span>{item.keys && <kbd>{item.keys}</kbd>}
      </button>
    </div>)}
  </div>;
}
