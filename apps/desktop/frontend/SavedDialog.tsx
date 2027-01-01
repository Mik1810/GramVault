import { ArrowLeft, Check, ChevronDown, CircleAlert, Loader2, Play, Send } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { FolderIcon } from './FolderIcon';
import { FILE_KINDS, PERIODS, wantedFiles, type ChatRow, type FileKinds, type Period } from './chatFiles';
import { ArchivePicker, type ArchiveFolder, type NewFolders } from './ArchivePicker';
import { savedReason } from './EditBar';
import { size } from './Explorer';
import { groupTop } from './fileGroups';
import { FileArt, FileGroups, FilesWindow, drawnOf, useGroups } from './FilesWindow';
import { NoticeToast } from './NoticeToast';
import { dateFormat, useI18n } from './i18n';
import { errorText, type UserError } from './i18n/errors';
import { offline, openVault, savedWords, type Live } from './live';
import { batches, byMonth, captionStem, chatFolder, choosable, filmLength, isOwnFolder, ownFolders, suggestedName, validName, withPage, type SavedFile, type SavedItem, type SavedMonth, type SavedName, type SavedStatus } from './savedFiles';
import { savedPicture } from './previews';
import { useSavedPictures } from './usePictures';

const day = dateFormat({ day: '2-digit', month: '2-digit', year: 'numeric' });
const monthName = dateFormat({ month: 'long', year: 'numeric' });
const bytes = (count: number) => size(String(count));
const REFRESH_MS = 1000;
// A page has few messages, and maybe no files: more are read until there is
// something to show, but not a whole chat of texts.
const ENOUGH_FILES = 30;
const PAGES = 10;

function FileState({ file, item }: { file: SavedFile; item: SavedItem | undefined }) {
  const { t } = useI18n();
  if (!item) return <span className="hint">{file.imported ? t('saved.states.imported') : day.format(new Date(file.date * 1000))}</span>;
  if (item.state === 'failed') {
    const reason = savedReason(item.reason);
    return <span className="files-failed" title={reason}><CircleAlert aria-hidden="true" />{t('saved.states.failed')}</span>;
  }
  const percent = item.state === 'downloading' && item.received !== null && item.size > 0 ? Math.min(100, Math.floor((item.received / item.size) * 100)) : null;
  return <span className="hint">{percent ? t('saved.downloading', { percent }) : t(`saved.states.${item.state}`)}</span>;
}

/** Makes folders in the archive, one at a time, and remembers them. */
function useNewFolders(live: Live): NewFolders {
  const [made, setMade] = useState<NewFolders['made']>([]);
  const [asked, setAsked] = useState<number | null>(null);
  const waiting = useRef<{ parentId: string; name: string; done: (folder: ArchiveFolder) => void; failed: (error?: UserError) => void } | null>(null);
  const answer = live.lastOk.create_folder;
  const refused = live.results.find((item) => item.id === asked && !item.ok);
  useEffect(() => {
    const now = waiting.current;
    if (asked === null || !now) return;
    if (answer?.id === asked) {
      const { node } = answer.result as { node: string };
      setMade((known) => [...known, { id: node, name: now.name, parentId: now.parentId }]);
      now.done({ id: node, name: now.name });
    } else if (refused) now.failed(refused.error ?? undefined);
    else return;
    waiting.current = null;
    setAsked(null);
  }, [answer, refused, asked]);
  return {
    made,
    create: (parentId, name) => new Promise((done, failed) => {
      waiting.current = { parentId, name, done, failed };
      void live.send({ command: 'create_folder', parent: parentId, name }, setAsked).then((sent) => { if (!sent) { waiting.current = null; failed(); } });
    }),
  };
}

/**
 * The files of the Saved Messages, or of the chat `from`, newest first, to bring into a folder of
 * their own, made by the first import, or into one the user chooses. It
 * closes once the import has started, as Transfers shows how it goes, and when
 * it cannot go on: the notices at the bottom right say why.
 */
export function SavedDialog({ live, close, from, back }: { live: Live; close: () => void; from?: ChatRow; back?: () => void }) {
  const { t } = useI18n();
  const chat = from?.chat_id ?? null;
  const [kinds, setKinds] = useState<FileKinds>('all');
  const [period, setPeriod] = useState<Period>('any');
  const filter = useMemo(() => wantedFiles(kinds, period, Date.now()), [kinds, period]);
  const vault = openVault(live.status);
  const [files, setFiles] = useState<SavedFile[]>([]);
  // Undefined until the first page; null after the oldest message.
  const [next, setNext] = useState<number | null>();
  const [asked, setAsked] = useState<number | null>(null);
  // Why the rest of the list was not read; `closed` hides the notice only.
  const [failed, setFailed] = useState<{ message: string; error?: UserError; closed?: boolean } | null>(null);
  const some = useRef(false);
  const [picked, setPicked] = useState<ReadonlySet<number>>(() => new Set());
  const [names, setNames] = useState<ReadonlyMap<number, string>>(() => new Map());
  const [problem, setProblem] = useState<number | null>(null);
  const [starting, setStarting] = useState(false);
  const [started, setStarted] = useState<{ ids: number[]; all: boolean }>({ ids: [], all: false });
  const [grid, setGrid] = useState(false);
  // Everything is wanted, also what is not read yet.
  const [whole, setWhole] = useState(false);
  // The folders from the top of the archive; null for the folder of their own.
  const [target, setTarget] = useState<ArchiveFolder[] | null>(null);
  const [picking, setPicking] = useState(false);
  const making = useNewFolders(live);
  const wanted = useRef(whole);
  wanted.current = whole;
  const round = useRef({ pages: 0, files: 0 });
  // Another filter may come before the answer to the one before.
  const turn = useRef(0);

  async function read(before: number | null, more = false) {
    if (!more) round.current = { pages: 0, files: 0 };
    setFailed(null);
    setAsked(-1);
    const mine = ++turn.current;
    const latest = () => mine === turn.current;
    const sent = await live.send({ command: 'saved_files', before, ...(from ? { chat, wanted: filter } : {}) }, (id) => { if (latest()) setAsked(id); });
    if (!sent && latest()) {
      setAsked(null);
      unread();
    }
  }
  function unread(error?: UserError) {
    const unread = t(from ? 'chats.filesUnread' : 'saved.unread');
    const message = error ? `${unread} ${errorText(error)}` : unread;
    // With nothing to choose from, the window is of no use.
    if (some.current) { setFailed({ message, error }); return; }
    close();
    live.notify?.(message, error, true);
  }
  function notStarted(part: boolean, error?: UserError) {
    close();
    const message = t(part ? 'saved.partStarted' : 'saved.notStarted');
    live.notify?.(error ? `${message} ${errorText(error)}` : message, error, true);
  }
  const readMore = useRef(read);
  readMore.current = read;
  useEffect(() => {
    setFiles([]);
    setNext(undefined);
    setWhole(false);
    wanted.current = false;
    void readMore.current(null);
  }, [filter]);
  useEffect(() => {
    const status = () => void live.send({ command: 'saved_status' });
    status();
    const timer = window.setInterval(status, REFRESH_MS);
    return () => window.clearInterval(timer);
    // The interval asks through the same `live`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  // It may cover the buttons, and the list keeps "Try again": it leaves by itself.
  useEffect(() => {
    if (!failed || failed.closed) return;
    const timer = window.setTimeout(() => setFailed({ ...failed, closed: true }), 5000);
    return () => window.clearTimeout(timer);
  }, [failed]);
  const page = live.lastOk.saved_files;
  const refused = live.results.find((item) => item.id === asked && !item.ok);
  useEffect(() => {
    if (asked === null) return;
    if (page?.id === asked) {
      const read = page.result as { files: SavedFile[]; next: number | null };
      // A chat may have other files with another filter.
      if (read.files.length || from) some.current = true;
      setFiles((known) => withPage(known, read.files));
      setNext(read.next);
      if (wanted.current) setPicked((known) => new Set([...known, ...read.files.map((file) => file.message)]));
      const { current } = round;
      current.pages += 1;
      current.files += read.files.length;
      if (read.next !== null && (wanted.current || (current.files < ENOUGH_FILES && current.pages < PAGES))) void readMore.current(read.next, true);
      else setAsked(null);
    } else if (refused) {
      setAsked(null);
      unread(refused.error ?? undefined);
    }
  }, [page, refused, asked]);

  const status = live.lastOk.saved_status?.result as SavedStatus | undefined;
  const items = useMemo(() => new Map((status?.vault_id === vault ? status?.items ?? [] : []).filter((item) => (item.chat ?? null) === chat).map((item) => [item.message, item])), [status, vault, chat]);
  // The next import starts a new list: what this one brought in stays known.
  useEffect(() => setFiles((known) => (known.some((file) => !file.imported && items.get(file.message)?.state === 'imported')
    ? known.map((file) => (items.get(file.message)?.state === 'imported' ? { ...file, imported: true } : file)) : known)), [items]);
  // Once on its way it is not chosen any more, also if it then fails.
  useEffect(() => setPicked((known) => {
    const left = [...known].filter((message) => !['waiting', 'downloading', 'uploading'].includes(items.get(message)?.state ?? ''));
    return left.length < known.size ? new Set(left) : known;
  }), [items]);
  const free = useMemo(() => choosable(files, items), [files, items]);
  const open = useMemo(() => new Set(free.map((file) => file.message)), [free]);
  const chosen = useMemo(() => free.filter((file) => picked.has(file.message)), [free, picked]);
  const words = savedWords();
  const nameOf = (file: SavedFile): SavedName => {
    const name = suggestedName(file, words);
    return { ...name, stem: names.get(file.message) ?? name.stem };
  };
  const rename = (message: number, stem: string) => {
    setProblem(null);
    setNames((known) => new Map(known).set(message, stem));
  };
  const pick = (messages: readonly number[], on: boolean) => {
    if (!on) setWhole(false);
    setPicked((known) => {
      const set = new Set(known);
      for (const message of messages) if (on) set.add(message); else set.delete(message);
      return set;
    });
  };

  const folder = from ? chatFolder(from.title, t('chats.folder')) : t('commands.pickSaved');
  async function start() {
    const wrong = chosen.find((file) => !validName(nameOf(file)));
    if (wrong) {
      setProblem(wrong.message);
      setGrid(false);
      return;
    }
    setWhole(false);
    setStarting(true);
    const ids: number[] = [];
    let all = true;
    setStarted({ ids, all: false });
    for (const batch of batches(chosen)) {
      const list = batch.map((file) => {
        const { stem, extension } = nameOf(file);
        return { message: file.message, name: stem.trim() + extension, size: file.size };
      });
      if (!await live.send({ command: 'start_saved', vault_id: vault, ...(from ? { chat } : {}), ...(target ? { parent: target.at(-1)!.id } : { own: from ? [folder] : ownFolders(folder) }), files: list }, (id) => ids.push(id))) { all = false; break; }
    }
    if (!all) { notStarted(ids.length > 0); return; }
    setStarted({ ids, all });
    void live.send({ command: 'saved_status' });
  }
  const startRefused = live.results.find((item) => started.ids.includes(item.id) && !item.ok);
  // They are answered in order, and only the last answer is kept.
  const accepted = started.all && !startRefused && (live.lastOk.start_saved?.id ?? -1) >= Math.max(...started.ids);
  useEffect(() => {
    if (accepted) close();
    else if (startRefused) notStarted(startRefused.id > started.ids[0], startRefused.error ?? undefined);
    // `close` is another function at each draw.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [accepted, startRefused]);

  const reading = asked !== null;
  const readingAll = whole && reading;
  const every = free.length > 0 && chosen.length === free.length && (next === null || readingAll);
  function selectAll() {
    if (every) { setWhole(false); setPicked(new Set()); return; }
    setPicked(new Set(free.map((file) => file.message)));
    if (next === null) return;
    setWhole(true);
    // A page being read goes on by itself with the next ones.
    wanted.current = true;
    if (!reading) void read(next ?? null);
  }

  const months = useMemo(() => byMonth(files), [files]);
  const view = useGroups<SavedFile, SavedMonth>(months, grid);
  const { shape } = view;
  const drawn = drawnOf(view).filter(savedPicture).map((file) => file.message);
  const pictureOf = useSavedPictures(chat, drawn, !offline(live));
  // The name to correct may be far from what is drawn: there first.
  useEffect(() => {
    if (problem === null || grid) return;
    const top = groupTop(months, shape, (file) => file.message === problem);
    if (top !== null && view.body.current && !document.getElementById(`saved-${problem}`)) view.body.current.scrollTop = top;
    const timer = window.setTimeout(() => document.getElementById(`saved-${problem}`)?.focus(), 60);
    return () => window.clearTimeout(timer);
    // Only when a name is refused, not at each scroll.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [problem, grid]);

  const art = (file: SavedFile, name: string) => <FileArt picture={pictureOf(file.message)} name={name} />;
  const row = (file: SavedFile) => {
    const { message } = file;
    const item = items.get(message);
    const name = nameOf(file);
    const suggested = name.stem + name.extension;
    if (!open.has(message)) {
      const shown = item?.name ?? suggested;
      return <li className="files-row" key={message} data-off="" style={{ height: shape.line }}>
        <input type="checkbox" aria-label={t('saved.pick', { name: shown })} checked={false} disabled />
        <span className="files-art">{art(file, shown)}</span>
        <span className="files-text"><span className="files-fixed" title={shown}>{shown}</span></span>
        <span className="hint files-size">{bytes(file.size)}</span>
        <span className="files-state"><FileState file={file} item={item} /></span>
      </li>;
    }
    const stem = file.caption ? captionStem(file, name.extension) : null;
    return <li className="files-row" key={message} style={{ height: shape.line }}>
      <input type="checkbox" aria-label={t('saved.pick', { name: suggested })} checked={picked.has(message)} onChange={(event) => pick([message], event.target.checked)} />
      <span className="files-art">{art(file, suggested)}</span>
      <span className="files-text">
        <span className="saved-name">
          <span className="saved-stem" data-text={name.stem}><input id={`saved-${message}`} type="text" size={1} value={name.stem} spellCheck={false} aria-label={t('saved.name')} aria-invalid={problem === message}
            onChange={(event) => rename(message, event.target.value)} /></span>
          <span>{name.extension}</span>
        </span>
        {problem === message ? <span className="files-failed" role="alert">{t('saved.badName')}</span>
          : file.caption && <span className="saved-caption hint"><span title={file.caption}>{file.caption}</span>
            {stem && stem !== name.stem && <button type="button" className="link" onClick={() => rename(message, stem)}>{t('saved.useCaption')}</button>}
          </span>}
      </span>
      <span className="hint files-size">{bytes(file.size)}</span>
      <span className="files-state"><FileState file={file} item={item} /></span>
    </li>;
  };
  const tile = (file: SavedFile) => {
    const { message } = file;
    const item = items.get(message);
    const free = open.has(message);
    const name = nameOf(file);
    const shown = (free ? null : item?.name) ?? name.stem + name.extension;
    return <li key={message}>
      <button type="button" className="files-tile" aria-pressed={free && picked.has(message)} disabled={!free} title={[shown, file.caption].filter(Boolean).join('\n')}
        onClick={() => pick([message], !picked.has(message))}>
        <span className="files-cover">{art(file, shown)}
          {free && <span className="saved-check"><Check aria-hidden="true" /></span>}
          {(item || file.imported) && <span className="files-badge"><FileState file={file} item={item} /></span>}
          {!!file.duration && <span className="files-film"><Play aria-hidden="true" />{filmLength(file.duration)}</span>}
        </span>
        <span className="files-under">{shown}</span>
        <span className="hint">{bytes(file.size)}</span>
      </button>
    </li>;
  };

  const into = target ? target.at(-1)!.name : folder;
  const own = target ? target.length === 2 && isOwnFolder({ name: into, parentId: target[0].id }, target[0].id) : !from;
  const destination = <div className="saved-into"><span className="hint">{t('saved.into')}</span>
    <FolderIcon saved={own} /><b title={target?.map((folder) => folder.name).join(' / ') ?? into}>{into}</b>
    <button type="button" className="link" disabled={starting} onClick={() => setPicking(true)}>{t('saved.change')}</button></div>;
  const filters = from && <div className="files-filters">
    <label className="language-picker"><select aria-label={t('chats.fileKind')} value={kinds} disabled={starting} onChange={(event) => setKinds(event.target.value as FileKinds)}>
      {FILE_KINDS.map((one) => <option key={one} value={one}>{t(`chats.files.${one}`)}</option>)}</select><ChevronDown size={16} aria-hidden="true" /></label>
    <label className="language-picker"><select aria-label={t('chats.period')} value={period} disabled={starting} onChange={(event) => setPeriod(event.target.value as Period)}>
      {PERIODS.map((one) => <option key={one} value={one}>{t(`chats.periods.${one}`)}</option>)}</select><ChevronDown size={16} aria-hidden="true" /></label>
  </div>;
  return <><FilesWindow tools={filters}
    icon={back ? <button type="button" className="files-back" aria-label={t('chats.back')} title={t('chats.back')} onClick={back}><ArrowLeft aria-hidden="true" /></button> : <Send aria-hidden="true" />}
    title={from ? from.title || t('chats.deleted') : t('saved.title')} text={t('saved.text')} grid={grid} setGrid={setGrid} close={close}
    notice={failed && !failed.closed && <NoticeToast failed message={failed.message} error={failed.error} close={() => setFailed({ ...failed, closed: true })} />}
    submit={() => { if (chosen.length && !starting && !readingAll) void start(); }}>
      {!from && destination}
      <div className="saved-all">
        <label><input type="checkbox" checked={every} disabled={!free.length} onChange={selectAll} />{t('saved.selectAll')}</label>
        <span className="hint" role="status">{readingAll && <Loader2 className="spinning" aria-hidden="true" />}
          {readingAll ? t('saved.readingOlder') : ''} {chosen.length > 0 && t('saved.chosen', { count: chosen.length, size: bytes(chosen.reduce((sum, file) => sum + file.size, 0)) })}</span>
      </div>
      <FileGroups<SavedFile, SavedMonth> view={view} item={grid ? tile : row} heading={(month) => {
        const mine = month.files.filter((file) => open.has(file.message)).map((file) => file.message);
        const picks = mine.filter((message) => picked.has(message)).length;
        const all = mine.length > 0 && picks === mine.length;
        const title = monthName.format(month.date);
        return <label>
          <input type="checkbox" aria-label={t('saved.month', { month: title })} checked={all} disabled={!mine.length} onChange={() => pick(mine, !all)} />
          <span className="saved-monthname">{title}</span>
        </label>;
      }}>
        {!reading && !failed && next === null && files.length === 0 && <p className="files-note hint">{t(!from ? 'saved.empty' : kinds === 'all' && period === 'any' ? 'chats.empty' : 'chats.filtered')}</p>}
        {reading && !readingAll && <p className="files-note hint"><Loader2 className="spinning" aria-hidden="true" />{t(from ? 'chats.readingFiles' : 'saved.reading')}</p>}
        {!reading && next !== null && (next !== undefined || failed) && <p className="files-note">
          <button type="button" className="link" onClick={() => void read(next ?? null)}>{t(failed ? 'common.retry' : 'saved.older')}</button></p>}
      </FileGroups>
      <div className="files-foot">
        {from && destination}
        <div className="files-actions">
          <button type="button" className="action" onClick={close}>{t('common.close')}</button>
          <button className="action primary" disabled={!chosen.length || starting || readingAll || offline(live)}>{chosen.length ? t('saved.start', { count: chosen.length }) : t('saved.startNone')}</button>
        </div>
      </div>
  </FilesWindow>
    {picking && vault && <ArchivePicker vault={vault} start={target ?? []} making={making} close={() => setPicking(false)}
      choose={(path) => { setTarget(path); setPicking(false); }} />}
  </>;
}
