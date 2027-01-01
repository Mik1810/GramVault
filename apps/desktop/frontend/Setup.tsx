import { invoke } from '@tauri-apps/api/core';
import { ArrowLeft, Check, ChevronRight, CircleAlert, CodeXml, Copy, ExternalLink, FolderOpen, FolderPlus, KeyRound, Languages, Loader2, MousePointer2 } from 'lucide-react';
import { Fragment, useEffect, useState, type FormEvent, type ReactNode } from 'react';
import icon from '../icons/icon.png';
import { dateFormat, rich, useI18n } from './i18n';
import { ErrorDetails, errorText, toUserError, type UserError } from './i18n/errors';
import { LanguagePicker } from './i18n/LanguagePicker';
import type { Live } from './live';
import { PasswordField } from './PasswordField';
import { isWindows } from './platform';
import { dayOf, initials, keyGroups } from './setupPages';
import { useFromStore } from './storeInstall';
import type { Picture } from './previews';
import { useChatPhotos } from './usePictures';

/** The five steps of the first configuration; the welcome comes before them. */
export const STEP = { welcome: -1, site: 0, codes: 1, signIn: 2, choose: 3, archive: 4 } as const;
const STEPS = [0, 1, 2, 3, 4];

/**
 * True once `active` has stayed true for `delay` ms: short waits show no
 * spinner at all, only the ones the user would notice.
 */
export function useDelayed(active: boolean, delay = 500): boolean {
  const [shown, setShown] = useState(false);
  useEffect(() => {
    if (!active) { setShown(false); return; }
    const timer = window.setTimeout(() => setShown(true), delay);
    return () => window.clearTimeout(timer);
  }, [active, delay]);
  return active && shown;
}

/**
 * On Linux the start reads the credentials from the system keyring, which may
 * be waiting for its password: true to say so instead of a bare wait.
 */
export function useKeyringWait(live: Live): boolean {
  return useDelayed(live.startPending) && !isWindows;
}

/** Where the API credentials come from; the hash never reaches the window. */
export type ApiInfo = { source: 'development' | 'saved' | 'none'; apiId: number | null };

export function loadApiInfo(): Promise<ApiInfo> {
  return invoke<ApiInfo>('api_credentials');
}

/** The window size at which the column is drawn at its natural size: the default window. */
const BASE = { width: 880, height: 580 };
const MAX_SCALE = 1.75;

/**
 * How much the centre column is enlarged: 1 up to the base size, then in
 * proportion to the page area (the smaller of width and height decides),
 * in steps of 5% so a resize does not redraw at every pixel.
 */
function useColumnScale(): number {
  const measure = () => {
    const ratio = Math.min(window.innerWidth / BASE.width, window.innerHeight / BASE.height);
    return Math.min(MAX_SCALE, Math.max(1, Math.floor(ratio * 20) / 20));
  };
  const [scale, setScale] = useState(measure);
  useEffect(() => {
    const resize = () => setScale(measure());
    window.addEventListener('resize', resize);
    return () => window.removeEventListener('resize', resize);
  }, []);
  return scale;
}

/**
 * One page: one thing to do in a centred column, which grows with the
 * window. `step` is drawn at the top, or null outside the first
 * configuration. `name` tells the pages apart: a click that changes page must
 * never land on the next page's button, reused in place by React.
 */
export function SetupPage({ name, step, back, wide = false, about, children }: {
  name: string; step: number | null; back?: () => void; wide?: boolean; about?: string; children: ReactNode;
}) {
  const scale = useColumnScale();
  const { t } = useI18n();
  return <main className="setup" aria-labelledby="setup-title">
    <div className="setup-bar">
      {back && <button type="button" className="setup-back" aria-label={t('setup.back')} title={t('setup.back')} onClick={back}><ArrowLeft aria-hidden="true" /></button>}
      {step !== null && step >= 0 && <div className="setup-steps" role="img" aria-label={t('setup.stepOf', { step: step + 1, total: STEPS.length })}>
        {STEPS.map((one) => <span key={one} data-done={one <= step || undefined} />)}</div>}
      {step === STEP.welcome && <div className="setup-language"><Languages aria-hidden="true" /><LanguagePicker /></div>}
    </div>
    <div className="setup-body">
      <div className={wide ? 'setup-column wide' : 'setup-column'} style={scale > 1 ? { zoom: scale } : undefined} key={name}>{children}</div>
    </div>
    {about && <p className="setup-small setup-about">{about}</p>}
  </main>;
}

export function Head({ title, children }: { title: string; children?: ReactNode }) {
  return <><h1 id="setup-title">{title}</h1>{children && <p className="setup-lead">{children}</p>}</>;
}

/** What the page's button waits for: off at once, with `text` and a spinner once the wait is `slow`. */
export type Wait = { slow: boolean; text: string } | null;

/** The button of a page: without `run` it sends the form it is in. */
export function Go({ label, run, wait = null, disabled = false }: { label: string; run?: () => void; wait?: Wait; disabled?: boolean }) {
  return <button type={run ? 'button' : 'submit'} className="action primary setup-go" disabled={disabled || !!wait} aria-busy={wait?.slow || undefined} onClick={run}>
    {wait?.slow && <Loader2 aria-hidden="true" className="button-spinner" />}{wait?.slow ? wait.text : label}
  </button>;
}

/** The other way to go, which does not compete with the button. */
export function Quiet({ run, disabled, children }: { run: () => void; disabled?: boolean; children: ReactNode }) {
  return <button type="button" className="setup-quiet" disabled={disabled} onClick={run}>{children}</button>;
}

/** The fields of a page and its button, sent together also with Enter. */
export function SetupForm({ send, fields, children }: { send: () => void; fields: ReactNode; children: ReactNode }) {
  return <form className="setup-form" noValidate onSubmit={(event: FormEvent) => { event.preventDefault(); send(); }}>
    <div className="setup-fields">{fields}</div>
    {children}
  </form>;
}

/** What is wrong with the fields above, in a line. */
export function Wrong({ children, error }: { children?: ReactNode; error?: UserError | null }) {
  return children ? <div role="alert" className="setup-wrong"><p>{children}</p>{error?.detail && <ErrorDetails error={error} />}</div> : null;
}

/** What did not work, why, and what to do: the technical part stays closed. */
export function Failed({ title, why, error, children }: { title: string; why?: string; error: UserError | null | undefined; children?: ReactNode }) {
  return <>
    <CircleAlert className="setup-sign" aria-hidden="true" />
    <div role="alert" className="setup-form"><Head title={title}>{why ?? errorText(error)}</Head></div>
    {children}
    <ErrorDetails error={error} />
  </>;
}

/** A wait with nothing to do meanwhile. */
export function Busy({ title, children }: { title: string; children?: ReactNode }) {
  return <><Loader2 className="setup-spin" aria-hidden="true" /><div role="status" className="setup-form"><Head title={title}>{children}</Head></div></>;
}

/** What GramVault is, and in the Microsoft Store version (#70) the demo archive, to see it without a Telegram account. */
export function Welcome({ begin, demo }: { begin: () => void; demo?: () => void }) {
  const { t } = useI18n();
  const store = useFromStore();
  return <>
    <img className="setup-logo" src={icon} alt="" />
    <Head title={t('setup.welcome.title')}>{t('setup.welcome.intro')}</Head>
    <Go label={t('setup.welcome.begin')} run={begin} />
    {demo && store && <Quiet run={demo}>{t('setup.welcome.demo')}</Quiet>}
  </>;
}

const Line = ({ width }: { width: number | string }) => <i className="site-line" style={{ width }} />;
const Pointer = () => <MousePointer2 className="site-pointer" />;
const Shot = ({ kind, children }: { kind: string; children: ReactNode }) => <div className="site-shot" aria-hidden="true">
  <header><i />my.telegram.org</header><div className={`site-view ${kind}`}>{children}</div>
</div>;

/** What my.telegram.org shows, in small, with what to press there. */
export function SitePage({ next }: { next: () => void }) {
  const { t } = useI18n();
  const [problem, setProblem] = useState<UserError | null>(null);
  const open = () => { setProblem(null); invoke('open_my_telegram').catch((reason: unknown) => setProblem(toUserError(reason))); };
  const link = <button type="button" className="setup-link" onClick={open}>my.telegram.org<ExternalLink aria-hidden="true" /></button>;
  return <>
    <Head title={t('setup.site.title')}>{t('setup.site.intro')}</Head>
    <ol className="site-story">
      <li><Shot kind="enter"><Line width={88} /><span className="site-spot">{t('setup.site.prefix')} <Line width={64} /></span><span className="site-spot hot">Next<Pointer /></span></Shot>
        <strong>{t('setup.site.enter')}</strong><span>{rich('setup.site.enterHow', { link })}</span></li>
      <li><Shot kind="home"><span className="site-spot hot"><CodeXml />Development Tools<Line width={70} /><Pointer /></span>
        <span className="site-spot"><Line width={34} /><Line width={50} /></span><span className="site-spot"><Line width={42} /><Line width={28} /></span></Shot>
        <strong>{t('setup.site.tools')}</strong><span>{t('setup.site.toolsHow')}</span></li>
      <li><Shot kind="fill"><span className="site-spot">App title<Line width="80%" /></span><span className="site-spot">Short name<Line width="60%" /></span>
        <span className="site-chips"><span className="site-spot" /><span className="site-spot hot">Desktop<Pointer /></span><span className="site-spot" /></span></Shot>
        <strong>{t('setup.site.form')}</strong><span>{t('setup.site.formHow')}</span></li>
    </ol>
    {problem && <Wrong error={problem}>{errorText(problem)}</Wrong>}
    <Go label={t('setup.next')} run={next} />
  </>;
}

/** What is written in the page of the codes: kept until Telegram takes them. `id` is null until touched. */
export type Codes = { id: string | null; hash: string };
export const NO_CODES: Codes = { id: null, hash: '' };

/** As long as a real one, made up. */
const SAMPLE = { id: '28461937', hash: 'a3f19c0be27d45886fd1c94e70b2a85d' };

/**
 * api_id and api_hash of the user's own Telegram app. Saved ones are kept
 * when they are not touched; the hash saved is never shown again.
 */
export function CodesPage({ codes, change, info, refused, wait, saved }: {
  codes: Codes; change: (codes: Codes) => void; info: ApiInfo | null; refused: string | null; wait: Wait; saved: () => void;
}) {
  const { t } = useI18n();
  const [problem, setProblem] = useState<{ text: string; error?: UserError } | null>(null);
  const [touched, setTouched] = useState(false);
  const [saving, setSaving] = useState(false);
  const known = info?.source === 'saved' && !refused;
  const id = codes.id ?? (known && info.apiId !== null ? String(info.apiId) : '');
  const keep = known && !codes.hash.trim() && (!id.trim() || id.trim() === String(info.apiId));
  const off = saving || !!wait;
  const write = (next: Partial<Codes>) => { setTouched(true); setProblem(null); change({ ...codes, ...next }); };

  if (info?.source === 'development') return <>
    <Head title={t('setup.codes.savedTitle')}>{t('setup.codes.development')}</Head>
    {refused && <Wrong>{refused}</Wrong>}
    <Go label={t('setup.next')} run={saved} wait={wait} />
  </>;

  function send() {
    if (off) return;
    if (keep) { saved(); return; }
    if (!/^\d+$/.test(id.trim()) || Number(id.trim()) <= 0) { setProblem({ text: t('setup.codes.idInvalid') }); return; }
    if (!/^[0-9a-fA-F]{32}$/.test(codes.hash.trim())) { setProblem({ text: t('setup.codes.hashInvalid') }); return; }
    setSaving(true);
    invoke('save_api_credentials', { apiId: id.trim(), apiHash: codes.hash.trim() }).then(() => { setTouched(false); saved(); },
      (reason: unknown) => { const error = toUserError(reason); setProblem({ text: errorText(error), error }); })
      .finally(() => setSaving(false));
  }

  const wrong = problem?.text ?? (touched || off ? null : refused);
  return <>
    <Head title={t(known ? 'setup.codes.savedTitle' : 'setup.codes.title')}>{t(known ? 'setup.codes.savedIntro' : 'setup.codes.intro')}</Head>
    <SetupForm send={send} fields={<>
      <label>App api_id
        <input value={id} inputMode="numeric" autoComplete="off" spellCheck={false} maxLength={12} placeholder={SAMPLE.id}
          onChange={(event) => write({ id: event.target.value })} disabled={off} autoFocus />
      </label>
      <label>App api_hash
        <PasswordField value={codes.hash} autoComplete="off" spellCheck={false} maxLength={64} placeholder={known ? '•'.repeat(32) : SAMPLE.hash}
          onChange={(event) => write({ hash: event.target.value })} disabled={off} />
      </label>
      {wrong && <Wrong error={problem?.error}>{wrong}</Wrong>}
    </>}>
      <Go label={t('setup.next')} wait={wait ?? (saving ? { slow: false, text: '' } : null)} />
    </SetupForm>
  </>;
}

/** Create an archive, or open one there is already. */
export function ChoosePage({ create, open, children }: { create: () => void; open: () => void; children?: ReactNode }) {
  const { t } = useI18n();
  const choice = (Icon: typeof FolderPlus, title: string, hint: string, run: () => void) => <button type="button" className="setup-choice" onClick={run}>
    <Icon aria-hidden="true" /><span><strong>{title}</strong><span>{hint}</span></span><ChevronRight aria-hidden="true" />
  </button>;
  return <>
    <Head title={t('archive.chooseTitle')}>{t('archive.chooseIntro')}</Head>
    <div className="setup-choices">
      {choice(FolderPlus, t('archive.createNew'), t('archive.createNewHint'), create)}
      {choice(FolderOpen, t('archive.useExisting'), t('archive.useExistingHint'), open)}
    </div>
    {children}
  </>;
}

export type ChannelRow = { chat_id: number; title: string; color?: number; last_message?: number | null; photo?: { blurred: string | null } | null };

/** Telegram's own colours behind the initials, in their order. */
const COLORS = [['#ff845e', '#d45246'], ['#febb5b', '#f68136'], ['#b694f9', '#6c61df'], ['#9ad164', '#46ba43'], ['#5bcbe3', '#359ad4'], ['#5caffa', '#408acf'], ['#ff8aac', '#d95574']];
const dayMonth = dateFormat({ day: 'numeric', month: 'long' });
const wholeDay = dateFormat({ day: 'numeric', month: 'long', year: 'numeric' });

/** The photo of a chat, blurred until it arrives, or its initials. `fetched` is of `useChatPhotos`. */
export function ChatFace({ chat, fetched }: { chat: Pick<ChannelRow, 'title' | 'color' | 'photo'>; fetched: Picture | undefined }) {
  const blurred = chat.photo?.blurred;
  const src = chat.photo ? (fetched && 'src' in fetched ? fetched.src : undefined) ?? (blurred ? `data:image/jpeg;base64,${blurred}` : undefined) : undefined;
  return src ? <img className="setup-face" src={src} alt="" />
    : <span className="setup-face" aria-hidden="true" style={{ background: `linear-gradient(${COLORS[(chat.color ?? 0) % COLORS.length].join(', ')})` }}>{initials(chat.title)}</span>;
}

/** The channels, as Telegram lists them: a click opens one. `opening` is the one being opened. */
export function ChannelList({ channels, online, opening, pick }: { channels: ChannelRow[]; online: boolean; opening: number | null; pick: (chat: number) => void }) {
  const { t } = useI18n();
  const photo = useChatPhotos(channels.filter((channel) => channel.photo).map((channel) => channel.chat_id), online);
  const slow = useDelayed(opening !== null);
  const now = new Date();
  const when = (seconds: number) => {
    const day = dayOf(seconds, now);
    if (day === 'today' || day === 'yesterday') return t(`archive.${day}`);
    return (day === 'day' ? dayMonth : wholeDay).format(new Date(seconds * 1000));
  };
  return <ul className="setup-channels">{channels.map((channel) =>
    <li key={channel.chat_id}><button type="button" disabled={opening !== null} aria-busy={opening === channel.chat_id || undefined} onClick={() => pick(channel.chat_id)}>
      <ChatFace chat={channel} fetched={channel.photo ? photo(channel.chat_id) : undefined} />
      <span><strong>{channel.title}</strong><span>{channel.last_message ? t('archive.lastMessage', { when: when(channel.last_message) }) : t('archive.noMessages')}</span></span>
      {slow && opening === channel.chat_id && <Loader2 aria-hidden="true" className="button-spinner" />}
    </button></li>)}</ul>;
}

/** The place of the channels while they are being listed. */
export function GhostList({ label }: { label: string }) {
  return <div className="setup-channels" role="status" aria-label={label}>{[46, 34, 52, 40].map((width, row) =>
    <div className="setup-ghost" key={width} style={{ animationDelay: `${row * .15}s` }}><i /><span><b style={{ width: `${width}%` }} /><b style={{ width: `${width - 12}%` }} /></span></div>)}</div>;
}

/** The recovery key of a new archive, to keep: nobody can give it again. */
export function RecoveryCard({ value, title }: { value: string; title: string }) {
  const { t } = useI18n();
  const [copied, setCopied] = useState<boolean | null>(null);
  const copy = () => void (navigator.clipboard?.writeText(value) ?? Promise.reject()).then(() => setCopied(true), () => setCopied(false));
  return <>
    <div className="recovery-card">
      <header><img src={icon} alt="" />{t('archiveEncryption.recovery')}
        <button type="button" onClick={copy}>{copied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}{t(copied ? 'errorBox.copied' : 'errorBox.copy')}</button></header>
      <div className="recovery-key">{keyGroups(value).map((group, at) => <Fragment key={at}><span>{group}</span><wbr /></Fragment>)}</div>
      <footer><span>{t('archive.keyOf', { title })}</span><span>{wholeDay.format(new Date())}</span></footer>
      <KeyRound aria-hidden="true" />
    </div>
    {copied === false && <Wrong>{t('archiveEncryption.copyFailed')}</Wrong>}
  </>;
}
