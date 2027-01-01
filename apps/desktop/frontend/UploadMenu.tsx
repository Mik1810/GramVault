import { ChevronDown, FileUp, FolderUp, MessagesSquare, Send, Upload } from 'lucide-react';
import { useCallback, useRef, useState } from 'react';
import { t } from './i18n';
import { Menu } from './Overflow';

/** What can be put in the open folder: files, a folder, or the Saved Messages. */
export function UploadMenu({ disabled, files, folder, saved, chats }: {
  disabled: boolean; files: () => void; folder: () => void;
  /** Missing unless the user lets the Saved Messages be read. */
  saved?: () => void;
  /** The same, for the chats they choose. */
  chats?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const close = useCallback((focus: boolean) => {
    setOpen(false);
    if (focus) anchor.current?.focus();
  }, []);
  const pick = (act: () => void) => () => { close(true); act(); };
  return <span className="more upload-menu">
    <button ref={anchor} type="button" className="command" aria-haspopup="menu" aria-expanded={open} disabled={disabled}
      onClick={() => setOpen((value) => !value)}><Upload aria-hidden="true" />{t('commands.upload')}<ChevronDown className="command-chevron" aria-hidden="true" /></button>
    {open && !disabled && <Menu label={t('commands.upload')} close={close}>
      <button type="button" role="menuitem" title={t('commands.uploadFilesTip')} onClick={pick(files)}><FileUp aria-hidden="true" />{t('commands.pickFiles')}</button>
      <button type="button" role="menuitem" onClick={pick(folder)}><FolderUp aria-hidden="true" />{t('commands.pickFolder')}</button>
      {saved && <button type="button" role="menuitem" onClick={pick(saved)}><Send aria-hidden="true" />{t('commands.pickSaved')}</button>}
      {chats && <button type="button" role="menuitem" onClick={pick(chats)}><MessagesSquare aria-hidden="true" />{t('commands.pickChats')}</button>}
    </Menu>}
  </span>;
}
