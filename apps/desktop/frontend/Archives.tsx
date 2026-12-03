import { Archive, Check, ChevronDown, Plus } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { t } from './i18n';
import { blocking, type Live } from './live';

type ChannelRow = { chat_id: number; title: string };

/**
 * The open archive at the top of the navigation pane, with the other
 * archives of the account (one per channel) and a way to create a new one.
 */
export function ArchiveSwitcher({ live, open, create }: { live: Live; open: (chat: number) => void; create: () => void }) {
  const snapshot = live.status?.snapshot ?? null;
  const current = (snapshot?.selection ?? snapshot?.saved_selection)?.chat_id ?? null;
  // Reading the list itself must not grey out the menu.
  const busy = blocking(live);
  const channels = (live.lastOk.list_channels?.result as { channels?: ChannelRow[] } | undefined)?.channels ?? null;
  const [expanded, setExpanded] = useState(false);
  const asked = useRef(false);
  const box = useRef<HTMLDivElement>(null);

  // The names come from the channel list: ask for it once, when nothing runs.
  useEffect(() => {
    if (asked.current || snapshot?.busy || !snapshot?.vault_open) return;
    asked.current = true;
    void live.send({ command: 'list_channels', offset: 0, limit: 200 });
  }, [snapshot?.busy, snapshot?.vault_open, live]);

  // Closes on Esc or on a click elsewhere.
  useEffect(() => {
    if (!expanded) return;
    const key = (event: KeyboardEvent) => { if (event.key === 'Escape') setExpanded(false); };
    const click = (event: PointerEvent) => { if (!box.current?.contains(event.target as Node)) setExpanded(false); };
    window.addEventListener('keydown', key);
    window.addEventListener('pointerdown', click);
    return () => { window.removeEventListener('keydown', key); window.removeEventListener('pointerdown', click); };
  }, [expanded]);

  const title = channels?.find((channel) => channel.chat_id === current)?.title ?? t('archives.fallback');
  return <div className="archive-switcher" ref={box}>
    <button className="archive-current" aria-haspopup="menu" aria-expanded={expanded} title={t('common.switchArchive')}
      onClick={() => {
        // Channels created meanwhile in Telegram appear on every opening.
        if (!expanded && !snapshot?.busy) void live.send({ command: 'list_channels', offset: 0, limit: 200 });
        setExpanded((value) => !value);
      }}>
      <Archive aria-hidden="true" /><span className="archive-name" title={title}>{title}</span><ChevronDown aria-hidden="true" />
    </button>
    {expanded && <div className="archive-menu" role="menu">
      {channels === null ? <p className="hint">{t('archives.loading')}</p>
        : channels.map((channel) => <button key={channel.chat_id} role="menuitem" disabled={!!busy}
          aria-current={channel.chat_id === current || undefined}
          onClick={() => { setExpanded(false); if (channel.chat_id !== current) open(channel.chat_id); }}>
          {channel.chat_id === current ? <Check aria-hidden="true" /> : <span className="archive-spacer" />}
          <span className="archive-name" title={channel.title}>{channel.title}</span>
        </button>)}
      <button role="menuitem" className="archive-new" disabled={!!busy} onClick={() => { setExpanded(false); create(); }}>
        <Plus aria-hidden="true" /><span>{t('archives.new')}</span>
      </button>
    </div>}
  </div>;
}
