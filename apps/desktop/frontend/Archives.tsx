import { Archive, Check, ChevronDown, Plus } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { t } from './i18n';
import { blocking, type Live } from './live';
import { useArchiveEncryption, type NewArchive } from './ArchiveEncryption';

type ChannelRow = { chat_id: number; title: string };

/**
 * The open archive at the top of the navigation pane, with the other
 * archives of the account (one per channel) and a way to create a new one.
 */
export function ArchiveSwitcher({ live, open, create }: { live: Live; open: (chat: number) => void; create: (archive: NewArchive) => void }) {
  const snapshot = live.status?.snapshot ?? null;
  const current = (snapshot?.selection ?? snapshot?.saved_selection)?.chat_id ?? null;
  // Reading the list itself must not grey out the menu.
  const busy = blocking(live);
  const channels = (live.lastOk.list_channels?.result as { channels?: ChannelRow[] } | undefined)?.channels ?? null;
  const [expanded, setExpanded] = useState(false);
  const [naming, setNaming] = useState(false);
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
      <button role="menuitem" className="archive-new" disabled={!!busy} onClick={() => { setExpanded(false); setNaming(true); }}>
        <Plus aria-hidden="true" /><span>{t('archives.new')}</span>
      </button>
    </div>}
    {naming && <NewArchiveDialog close={() => setNaming(false)} create={(name) => { setNaming(false); create(name); }} />}
  </div>;
}

/**
 * The name of a new archive, over the explorer. Creating one makes a real
 * private channel on Telegram, so the dialog says so before anything is sent.
 */
export function NewArchiveDialog({ close, create, generate }: { close: () => void; create: (archive: NewArchive) => void; generate?: () => Promise<string> }) {
  const [name, setName] = useState('');
  const protection = useArchiveEncryption(generate);
  useEffect(() => {
    const key = (event: KeyboardEvent) => { if (event.key === 'Escape') close(); };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [close]);
  const trimmed = name.trim();
  return <div className="dialog-backdrop" onPointerDown={(event) => { if (event.target === event.currentTarget) close(); }}>
    <form className="dialog new-archive-dialog" role="dialog" aria-modal="true" aria-labelledby="new-archive-title"
      onSubmit={(event) => { event.preventDefault(); if (trimmed && protection.ready) create({ title: trimmed, encryption: protection.encryption }); }}>
      <h2 id="new-archive-title">{t('archives.newTitle')}</h2>
      <label>{t('archive.channelName')}
        <input value={name} placeholder="GramVault" maxLength={128} spellCheck={false} autoFocus onChange={(event) => setName(event.target.value)} />
      </label>
      <p className="hint">{t('archives.dialogHint')}</p>
      {protection.fields}
      <div className="dialog-actions">
        <button type="button" className="action" onClick={close}>{t('common.cancel')}</button>
        <button className="action primary" disabled={!trimmed || !protection.ready}>{t('archive.createArchive')}</button>
      </div>
    </form>
  </div>;
}
