import { Archive, Check, ChevronDown, Plus } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { t } from './i18n';
import { blocking, type Live } from './live';
import { useArchiveEncryption, type NewArchive } from './ArchiveEncryption';
import { Menu } from './Overflow';

type ChannelRow = { chat_id: number; title: string };

/**
 * The open archive at the top of the navigation pane, with the other
 * archives of the account (one per channel) and a way to create a new one.
 */
/** The open archive's name, from the channel list; null until it is read. */
export function archiveTitle(live: Live | undefined): string | null {
  const snapshot = live?.status?.snapshot ?? null;
  const current = (snapshot?.selection ?? snapshot?.saved_selection)?.chat_id ?? null;
  const channels = (live?.lastOk.list_channels?.result as { channels?: ChannelRow[] } | undefined)?.channels ?? null;
  return channels?.find((channel) => channel.chat_id === current)?.title ?? null;
}

export function ArchiveSwitcher({ live, open, create }: { live: Live; open: (chat: number) => void; create: (archive: NewArchive) => void }) {
  const snapshot = live.status?.snapshot ?? null;
  const current = (snapshot?.selection ?? snapshot?.saved_selection)?.chat_id ?? null;
  // Reading the list itself must not grey out the menu.
  const busy = blocking(live);
  const channels = (live.lastOk.list_channels?.result as { channels?: ChannelRow[] } | undefined)?.channels ?? null;
  const [expanded, setExpanded] = useState(false);
  const [naming, setNaming] = useState(false);
  const asked = useRef(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const closeMenu = useCallback((restoreFocus: boolean) => {
    setExpanded(false);
    if (restoreFocus) trigger.current?.focus();
  }, []);

  // The names come from the channel list: ask for it once, when nothing runs.
  useEffect(() => {
    if (asked.current || snapshot?.busy || !snapshot?.vault_open) return;
    asked.current = true;
    void live.send({ command: 'list_channels', offset: 0, limit: 200 });
  }, [snapshot?.busy, snapshot?.vault_open, live]);

  const title = channels?.find((channel) => channel.chat_id === current)?.title ?? t('archives.fallback');
  return <div className="archive-switcher">
    <button ref={trigger} className="archive-current" aria-haspopup="menu" aria-expanded={expanded} title={t('common.switchArchive')}
      onClick={() => {
        // Channels created meanwhile in Telegram appear on every opening.
        if (!expanded && !snapshot?.busy) void live.send({ command: 'list_channels', offset: 0, limit: 200 });
        setExpanded((value) => !value);
      }}>
      <Archive aria-hidden="true" /><span className="archive-name" title={title}>{title}</span><ChevronDown aria-hidden="true" />
    </button>
    {expanded && <Menu className="archive-menu" label={t('common.switchArchive')} close={closeMenu}>
      {channels === null ? <p className="hint">{t('archives.loading')}</p>
        : channels.map((channel) => <button key={channel.chat_id} role="menuitem" disabled={!!busy}
          aria-current={channel.chat_id === current || undefined}
          onClick={() => { closeMenu(true); if (channel.chat_id !== current) open(channel.chat_id); }}>
          {channel.chat_id === current ? <Check aria-hidden="true" /> : <span className="archive-spacer" />}
          <span className="archive-name" title={channel.title}>{channel.title}</span>
        </button>)}
      <button role="menuitem" className="archive-new" disabled={!!busy} onClick={() => { closeMenu(true); setNaming(true); }}>
        <Plus aria-hidden="true" /><span>{t('archives.new')}</span>
      </button>
    </Menu>}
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
  const trimmed = name.trim();
  return <dialog ref={dialog} className="dialog-backdrop archive-dialog-shell" aria-labelledby="new-archive-title"
    onCancel={(event) => { event.preventDefault(); close(); }}
    onKeyDown={(event) => {
      if (event.key !== 'Tab') return;
      const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('button, input, textarea, select, [href], [tabindex]'))
        .filter((element) => element.tabIndex >= 0 && !element.matches(':disabled') && element.getClientRects().length > 0);
      const first = controls[0];
      const last = controls.at(-1);
      const edge = event.shiftKey ? first : last;
      if (event.target !== edge) return;
      event.preventDefault();
      (event.shiftKey ? last : first)?.focus();
    }}
    onPointerDown={(event) => { if (event.target === event.currentTarget) close(); }}>
    <form className="dialog new-archive-dialog"
      onSubmit={(event) => { event.preventDefault(); if (trimmed && protection.ready) create({ title: trimmed, encryption: protection.encryption }); }}>
      <h2 id="new-archive-title">{t('archives.newTitle')}</h2>
      <label>{t('archive.channelName')}
        <input value={name} placeholder="GramVault" maxLength={128} spellCheck={false} onChange={(event) => setName(event.target.value)} />
      </label>
      <p className="hint">{t('archives.dialogHint')}</p>
      {protection.fields}
      <div className="dialog-actions">
        <button type="button" className="action" onClick={close}>{t('common.cancel')}</button>
        <button className="action primary" disabled={!trimmed || !protection.ready}>{t('archive.createArchive')}</button>
      </div>
    </form>
  </dialog>;
}
