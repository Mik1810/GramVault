import { Loader2, MessagesSquare, Search } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { chatsNamed, rowsInSight, type ChatRow } from './chatFiles';
import { FilesWindow } from './FilesWindow';
import { useI18n } from './i18n';
import { errorText } from './i18n/errors';
import { offline, type Live } from './live';
import { SavedDialog } from './SavedDialog';
import { ChatFace } from './Setup';
import { useChatPhotos } from './usePictures';

/** Two lines of text and some room, whatever the size of the text. */
const lineOf = (text: number) => 2 * Math.ceil(text * 1.4) + 18;

/** Chooses a chat, then shows its files: the arrow there comes back here. */
export function ChatsDialog({ live, close }: { live: Live; close: () => void }) {
  const { t } = useI18n();
  const [asked, setAsked] = useState<number | null>(null);
  const [unsent, setUnsent] = useState(false);
  const [chats, setChats] = useState<ChatRow[] | null>(null);
  const [text, setText] = useState('');
  const [chosen, setChosen] = useState<ChatRow | null>(null);
  const scrolled = useRef(0);

  async function read() {
    setUnsent(false);
    setAsked(null);
    if (!await live.send({ command: 'list_chats' }, setAsked)) setUnsent(true);
  }
  // Read once; what is open stays as it was while its files are looked at.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => { void read(); }, []);
  const answer = live.lastOk.list_chats;
  useEffect(() => {
    if (asked !== null && answer?.id === asked) setChats((answer.result as { chats: ChatRow[] }).chats);
  }, [answer, asked]);
  const refused = live.results.find((item) => item.id === asked && !item.ok);

  if (chosen) return <SavedDialog key={chosen.chat_id} live={live} from={chosen} back={() => setChosen(null)} close={close} />;
  const shown = chats && chatsNamed(chats, text);
  return <FilesWindow narrow icon={<MessagesSquare aria-hidden="true" />} title={t('chats.title')} text={t('chats.text')} close={close} submit={() => undefined}>
    <label className="search chat-search"><Search size={16} aria-hidden="true" />
      <input type="text" autoFocus spellCheck={false} placeholder={t('chats.search')} aria-label={t('chats.search')} value={text}
        onChange={(event) => { scrolled.current = 0; setText(event.target.value); }} /></label>
    {shown?.length ? <ChatList key={text} chats={shown} online={!offline(live)} scrolled={scrolled} pick={setChosen} />
      : <div className="files-body">
        {shown ? <p className="files-note hint">{t(text.trim() ? 'chats.notFound' : 'chats.none')}</p>
          : refused || unsent ? <p className="files-note hint" role="alert">{t('chats.unread')}{refused?.error ? ` ${errorText(refused.error)}` : ''}
            <button type="button" className="link" onClick={() => void read()}>{t('common.retry')}</button></p>
            : <p className="files-note hint" role="status"><Loader2 className="spinning" aria-hidden="true" />{t('chats.reading')}</p>}
      </div>}
    <div className="files-foot"><div className="files-actions"><button type="button" className="action" onClick={close}>{t('common.close')}</button></div></div>
  </FilesWindow>;
}

/** There may be thousands: only those in sight are drawn, and have their photo asked for. */
function ChatList({ chats, online, scrolled, pick }: { chats: ChatRow[]; online: boolean; scrolled: { current: number }; pick: (chat: ChatRow) => void }) {
  const { t } = useI18n();
  const body = useRef<HTMLDivElement>(null);
  const [seen, setSeen] = useState({ top: scrolled.current, height: 400, text: 13 });
  const line = lineOf(seen.text);
  useLayoutEffect(() => {
    const element = body.current!;
    // Until the window is shown it has no height, and does not scroll.
    let placed = false;
    const update = () => {
      if (!element.clientHeight) return;
      if (!placed) element.scrollTop = scrolled.current;
      placed = true;
      scrolled.current = element.scrollTop;
      setSeen({ top: element.scrollTop, height: element.clientHeight, text: parseFloat(getComputedStyle(document.documentElement).fontSize) });
    };
    update();
    element.addEventListener('scroll', update, { passive: true });
    const resize = new ResizeObserver(update);
    resize.observe(element);
    return () => { element.removeEventListener('scroll', update); resize.disconnect(); };
  }, [scrolled]);
  const [first, last] = rowsInSight(chats.length, line, seen.top, seen.height);
  const drawn = chats.slice(first, last);
  const photo = useChatPhotos(drawn.filter((chat) => chat.photo).map((chat) => chat.chat_id), online);
  return <div className="files-body" ref={body}>
    <ul className="chat-list" style={{ paddingTop: first * line, paddingBottom: (chats.length - last) * line }}>
      {drawn.map((chat) => {
        const title = chat.title || t('chats.deleted');
        const kind = t(`chats.kinds.${chat.kind}`);
        return <li key={chat.chat_id} style={{ height: line }}><button type="button" disabled={chat.protected} title={title} onClick={() => pick(chat)}>
          <ChatFace chat={{ ...chat, title }} fetched={chat.photo ? photo(chat.chat_id) : undefined} />
          <span><span>{title}</span><span className="hint">{chat.protected ? t('chats.protected', { kind }) : kind}</span></span>
        </button></li>;
      })}
    </ul>
  </div>;
}
