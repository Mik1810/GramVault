import { invoke } from '@tauri-apps/api/core';
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import type { Encryption } from './ArchiveEncryption';
import type { Source } from './CatalogExplorer';
import { PhoneField } from './PhoneField';
import { rich, t as translate, useI18n } from './i18n';
import { errorText, type UserError } from './i18n/errors';
import { Busy, ChannelList, ChoosePage, CodesPage, Failed, GhostList, Go, Head, loadApiInfo, NO_CODES, Quiet, RecoveryCard, SetupForm, SetupPage, SitePage, STEP, useDelayed, useKeyringWait, Welcome, Wrong, type ApiInfo, type ChannelRow, type Wait } from './Setup';
import { archivePage, passwordProblem, worthRetrying, type Wanted } from './setupPages';
import { commandLabel, type Command, type Finished, type Live } from './live';
import { HELP, OpeningHelp, proxyUnread, WaitScreen } from './OpeningScreen';
import { PasswordField } from './PasswordField';
import { ProxyPage } from './ProxySettings';
import { RebuildBar } from './RebuildBar';
import { disconnected, numberLooksRight, OFFLINE_AFTER, passing, questionState } from './signIn';
import { CodeBox, useSignIn } from './SignInPage';

/** The sign-in states that ask the user for a value, with their dictionary key and field type. */
const prompts = {
  Phone: { key: 'phone', type: 'tel' },
  Code: { key: 'code', type: 'text' },
  Password: { key: 'password', type: 'password' },
  EmailAddress: { key: 'emailAddress', type: 'email' },
  EmailCode: { key: 'emailCode', type: 'text' },
} as const;
const prompt = (state: string) => (prompts as Record<string, (typeof prompts)[keyof typeof prompts] | undefined>)[questionState(state)];

/**
 * A refused answer, in the user's words. TDLib's description is redacted on
 * purpose (it may echo the input), so the step and the error code decide.
 */
function answerProblem(state: string, error: UserError | null): string {
  if (error?.code !== 'telegram_refused') return errorText(error);
  switch (state) {
    case 'Phone': return translate('answer.phone');
    case 'Code': case 'EmailCode': return translate('answer.code');
    case 'Password': return translate('answer.password');
    case 'EmailAddress': return translate('answer.email');
    default: return translate('answer.other');
  }
}

const deliveries = ['Telegram', 'Sms', 'Call', 'FlashCall', 'MissedCall', 'Fragment'] as const;

/** How the code was sent, when Telegram says so. */
function codeSent(delivery: string | null): string | null {
  const known = deliveries.find((item) => item === delivery);
  return known ? translate(`signIn.codeSent.${known}`) : null;
}

type Adopt = { chat_id: number; genesis_hash: string | null };
type Unlock = Adopt & { rebuild: boolean };
/** A new archive being described. Its secrets stay here only until it is open. */
type NewArchive = { title: string; secret: boolean; password: string; repeat: string; key: string };

const archiveCommands = ['start', 'adopt_vault', 'create_archive', 'initialize_channel', 'unlock_archive'];

/**
 * From launch to an open vault with as few questions as possible: the
 * session starts by itself, sign-in asks one value at a time, the saved
 * channel is reopened without asking, otherwise the user picks a channel.
 * One page for each thing to do; the first configuration also shows its
 * steps, which `again` leaves out after signing out. `chat` opens an archive
 * picked in the navigation pane; `create` creates one named in the New
 * archive dialog. `waits` is told
 * whether there is nothing to show yet; `covered`: the opening is over the
 * window meanwhile.
 */
export function Start({ live, ready, offline, proxy, demo, pick = false, again = false, chat, create, takeEncryption, credentialsFirst = false, covered = false, waits }: { live: Live; ready: (source: Source) => void; offline: () => void; proxy?: () => void; demo?: () => void; pick?: boolean; again?: boolean; chat?: number; create?: string; takeEncryption?: () => Encryption | undefined; credentialsFirst?: boolean; covered?: boolean; waits?: (waits: boolean) => void }) {
  const { status, results, notice } = live;
  const { t } = useI18n();
  // A stopped session (after logout, say) leaves its last state behind: ignore it.
  const snapshot = status?.running ? status.snapshot ?? null : null;
  const [answer, setAnswer] = useState('');
  const [answerMissing, setAnswerMissing] = useState(false);
  const [numberWrong, setNumberWrong] = useState(false);
  const [picked, setPicked] = useState<number | null>(null);
  // The last archive result seen when the user picked: only a newer one
  // tells that the archive picked is the one now open.
  const [baseline, setBaseline] = useState<Finished | undefined>(undefined);
  const [wanted, setWanted] = useState<Wanted>('choose');
  const [draft, setDraft] = useState<NewArchive>({ title: 'GramVault', secret: false, password: '', repeat: '', key: '' });
  const [draftProblem, setDraftProblem] = useState<'minimum' | 'mismatch' | 'generationFailed' | null>(null);
  const [making, setMaking] = useState(false);
  const [unlockValue, setUnlockValue] = useState('');
  const [recoveryKey, setRecoveryKey] = useState(false);
  const [unlockErrorDismissed, setUnlockErrorDismissed] = useState(false);
  // Pages of the setup before the session: welcome, my.telegram.org and its codes.
  const [page, setPage] = useState<'welcome' | 'site' | 'codes' | null>(credentialsFirst ? 'codes' : null);
  const [apiInfo, setApiInfo] = useState<ApiInfo | null>(null);
  const [codes, setCodes] = useState(NO_CODES);
  const [byNumber, setByNumber] = useState(false);
  const [proxying, setProxying] = useState(false);
  const [refused, setRefused] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  // Credentials saved: the page stays until Telegram asks the first question.
  const [connecting, setConnecting] = useState(false);
  const started = useRef(false);
  // Changing channel: never reopen the saved one on its own.
  const autoOpened = useRef(pick);
  const listed = useRef(false);
  const handledRefusal = useRef<Finished | undefined>(undefined);
  const setupLatch = useRef(false);

  // Start the Telegram session once when the window opens.
  useEffect(() => {
    if (!started.current && status && !status.running && !status.problem && !status.needsCredentials) {
      started.current = true;
      live.start();
    }
  }, [status, live]);

  const signedIn = snapshot?.state === 'Ready' && snapshot.account_verified;
  const busy = snapshot?.busy ?? null;
  // Each sign-in step starts with an empty field: the phone field reports
  // its value again after every render, so the number would otherwise
  // reappear in the code field.
  const authState = snapshot ? questionState(snapshot.state) : null;
  const lastAnswer = results.find((item) => item.command === 'answer');
  // What was refused to an earlier question is not shown under the next one:
  // a number refused, then the code scanned and the password asked for.
  const [earlierAnswer, setEarlierAnswer] = useState<Finished | undefined>(undefined);
  useEffect(() => { setAnswer(''); setAnswerMissing(false); setNumberWrong(false); setEarlierAnswer(lastAnswer); }, [authState]);
  const phoneChange = useCallback((value: string) => { setAnswer(value); setNumberWrong(false); if (value) setAnswerMissing(false); }, []);
  // The last sign-in question shown: while Telegram checks the answer and
  // the next state arrives, the setup keeps that page instead of a wait page.
  const lastPrompt = useRef<string | null>(null);
  if (snapshot && prompt(snapshot.state)) lastPrompt.current = questionState(snapshot.state);
  if (signedIn) lastPrompt.current = null;
  const lastStart = results.find((item) => archiveCommands.includes(item.command));
  // Sent and not over yet: no second press can send it twice while the
  // window does not know that it is at work.
  const [sent, setSent] = useState<string | null>(null);
  useEffect(() => setSent(null), [lastStart?.id]);
  const held = useRef<Command | null>(null);
  const submit = (command: Command) => void live.send(command).then((queued) => { if (!queued) setSent(null); });
  const ask = (command: Command) => {
    setSent(command.command);
    // The channels are being read again: it goes right after.
    if (busy) held.current = command;
    else submit(command);
  };
  useEffect(() => {
    if (busy || !held.current) return;
    submit(held.current);
    held.current = null;
  }, [busy]);
  const lastList = results.find((item) => item.command === 'list_channels');
  // `Choose another channel` sets aside the question of this result.
  const [setAside, setSetAside] = useState<Finished | undefined>(undefined);
  const asking = lastStart?.ok && lastStart.command === 'start' && lastStart !== setAside;
  const adopt = asking ? (lastStart.result as { needs_adopt?: Adopt }).needs_adopt ?? null : null;
  const unlockStart = live.lastOk.start;
  const unlock = unlockStart && unlockStart !== setAside && (lastStart === unlockStart ||
    (lastStart?.command === 'unlock_archive' && !lastStart.ok))
    ? (unlockStart.result as { needs_unlock?: Unlock }).needs_unlock ?? null : null;
  useEffect(() => {
    setUnlockValue('');
    setRecoveryKey(false);
    setUnlockErrorDismissed(false);
  }, [unlockStart?.id]);
  const emptyChannel = asking ? (lastStart.result as { empty_channel?: { chat_id: number } }).empty_channel ?? null : null;
  const listing = live.lastOk.list_channels?.result as { channels: ChannelRow[] } | undefined;
  const channels = listing?.channels ?? null;
  const needsCredentials = !!status?.needsCredentials && !saved;

  // While changing channel the archive still open does not count: only the
  // successful result of the pick does.
  const vaultOpen = !!snapshot?.vault_open && (!pick || (picked !== null && !!lastStart?.ok && lastStart !== baseline && !busy));

  // The first configuration keeps its frame until the archive is open.
  if (!pick && chat === undefined && (credentialsFirst || needsCredentials || (snapshot && prompt(snapshot.state))
    || (signedIn && !snapshot?.saved_selection && !vaultOpen))) setupLatch.current = true;
  const setup = setupLatch.current;
  const current = page ?? (needsCredentials ? (status?.problem ? 'codes' : 'welcome') : null);

  const signIn = useSignIn(live, current === null);

  useEffect(() => {
    if (current) void loadApiInfo().then(setApiInfo, () => setApiInfo(null));
  }, [current]);
  // Telegram took them: nothing keeps them any longer.
  useEffect(() => { if (signedIn) setCodes(NO_CODES); }, [signedIn]);

  // Telegram refused the credentials at sign-in, to the code or to the
  // number: back to their page.
  const lastSignIn = results.find((item) => item.command === 'answer' || item.command === 'sign_in_qr');
  useEffect(() => {
    if (!lastSignIn || lastSignIn.ok || lastSignIn === handledRefusal.current || lastSignIn.error?.code !== 'api_credentials_refused') return;
    handledRefusal.current = lastSignIn;
    if (setup) { setRefused(translate('setup.codes.refused')); setPage('codes'); }
  }, [lastSignIn, setup]);

  // Reopen the saved channel on its own; list channels when there is none.
  useEffect(() => {
    if (!signedIn || busy || vaultOpen) return;
    if (snapshot?.saved_selection && !autoOpened.current) {
      autoOpened.current = true;
      void live.send({ command: 'start' });
    } else if (chat === undefined && create === undefined && (pick || !snapshot?.saved_selection || (lastStart && !lastStart.ok)) && !listed.current) {
      listed.current = true;
      void live.send({ command: 'list_channels', offset: 0, limit: 200 });
    }
  }, [signedIn, busy, vaultOpen, snapshot, live, pick, lastStart]);

  // The vault is open: hand over to Explorer with its catalog.
  const vault = vaultOpen ? snapshot?.selection?.vault_id ?? null : null;
  useEffect(() => {
    if (!vault) return;
    let active = true;
    void invoke<Source[]>('catalog_sources').then((list) => {
      const source = list.find((item) => item.vault === vault);
      if (active && source) ready(source);
    }, () => undefined);
    return () => { active = false; };
  }, [vault, ready]);

  // The setup never swaps to a page that only waits: the page stays and its
  // button shows the wait, and only after half a second (short waits show
  // nothing at all).
  const promptShown = !!snapshot && !!prompt(snapshot.state);
  const starting = !!status && !status.running && !status.problem;
  const signingIn = !!status?.running && !signedIn && !promptShown;
  const slow = useDelayed(connecting || starting || signingIn || !!vault || !!signIn.now.number || (!!busy && busy !== 'list_channels' && !busy.startsWith('sign_in_')));
  const keyringWait = useKeyringWait(live);
  /** What a button waits for, if it does. */
  const waitFor = (active: boolean, text: string): Wait => active ? { slow, text } : null;
  const late = useDelayed(!!snapshot && disconnected(snapshot.connection), OFFLINE_AFTER);

  // Reopening the saved archive goes through several states (starting,
  // connecting, signed in, opening) in about a second. At launch the opening
  // covers them all; later on, back from the offline catalogs, say, the
  // window stays empty and only a longer wait shows a screen. Either way no
  // state flashes a card of its own, nor the archive choice shows before the
  // saved one opens.
  const reopening = !setup && !pick && chat === undefined && create === undefined && !!status && !needsCredentials;
  const savedPending = signedIn && !!snapshot?.saved_selection && !adopt && !emptyChannel
    && (!lastStart || (lastStart.ok && (!!busy || !!vault)) || (!lastStart.ok && !!busy));
  const unread = proxyUnread(live);
  const quiet = reopening && (
    unread
    || (!status?.running && !status?.problem)
    || (!!status?.running && !snapshot)
    || (!!snapshot && !signedIn && [...passing, 'Ready'].includes(snapshot.state))
    || savedPending);
  const quietSlow = useDelayed(quiet, 700);
  const quietLong = useDelayed(quiet, HELP);
  const known = !!status;
  useEffect(() => { if (known) waits?.(quiet); }, [known, quiet, waits]);

  useEffect(() => {
    if (!connecting) return;
    if (promptShown || signedIn || (status && !status.running && status.problem)) { setConnecting(false); setPage(null); }
  }, [connecting, promptShown, signedIn, status]);

  // Back on the window (after creating a channel in Telegram, say): the
  // channel list is read again while it is on screen.
  useEffect(() => {
    const refresh = () => {
      if (listed.current && signedIn && !busy && !vaultOpen && chat === undefined) void live.send({ command: 'list_channels', offset: 0, limit: 200 });
    };
    window.addEventListener('focus', refresh);
    return () => window.removeEventListener('focus', refresh);
  }, [signedIn, busy, vaultOpen, chat, live]);

  // An archive chosen in the navigation pane opens without another click.
  const chatPicked = useRef(false);
  useEffect(() => {
    if (chat === undefined || chatPicked.current || !signedIn || busy) return;
    chatPicked.current = true;
    choose(chat);
  });

  // An archive named in the New archive dialog is created without another click.
  const createSent = useRef(false);
  useEffect(() => {
    if (create === undefined || createSent.current || !signedIn || busy) return;
    createSent.current = true;
    const secrets = takeEncryption?.();
    const archive = { title: create, secret: !!secrets, password: secrets?.password ?? '', repeat: secrets?.password ?? '', key: secrets?.recovery_key ?? '' };
    setDraft(archive);
    createArchive(archive);
  });

  // The number can be typed while the code is asked for.
  const answering = !!signIn.now.number || (!!busy && !busy.startsWith('sign_in_'));

  function submitAnswer() {
    if (!snapshot || answering) return;
    if (!answer.trim()) { setAnswerMissing(true); return; }
    // What is written stays in its field, to correct it if it is refused.
    if (authState === 'Phone') {
      if (numberLooksRight(answer)) signIn.submit(answer.trim());
      else setNumberWrong(true);
      return;
    }
    void live.send({ command: 'answer', generation: snapshot.generation, value: answer });
  }

  /** Credentials saved (or kept): start, or restart, the session. */
  function credentialsSaved() {
    setRefused(null);
    setSaved(true);
    setConnecting(true);
    started.current = true;
    live.start();
  }

  /** Records a pick; the window waits for its result before switching. */
  function pickArchive(chat: number) {
    setPicked(chat);
    setBaseline(lastStart);
  }

  function choose(chat: number) {
    pickArchive(chat);
    ask({ command: 'start', chat_id: chat });
  }

  /** Pressing the button is the confirmation, also of having saved the recovery key. */
  function createArchive(archive: NewArchive) {
    // A new archive counts as the pick while changing channel.
    pickArchive(0);
    const encryption: Encryption | undefined = archive.secret ? { password: archive.password, recovery_key: archive.key, recovery_saved: true } : undefined;
    // The channel description is written in the user's language.
    ask({ command: 'create_archive', title: archive.title.trim(), description: t('archive.channelDescription'), encryption });
  }

  function nameChosen() {
    if (!draft.title.trim()) return;
    if (draft.secret) setWanted('password');
    else createArchive(draft);
  }

  function passwordChosen() {
    const problem = passwordProblem(draft.password, draft.repeat);
    setDraftProblem(problem);
    if (problem || making) return;
    if (draft.key) { setWanted('recovery'); return; }
    setMaking(true);
    invoke<string>('new_archive_recovery_key').then((key) => {
      setDraft((now) => ({ ...now, key }));
      setWanted('recovery');
    }, () => setDraftProblem('generationFailed')).finally(() => setMaking(false));
  }

  /** Leaves what the last command asked or told, for a page of the archive. */
  function goTo(next: Wanted) {
    setSetAside(unlock ? unlockStart : lastStart);
    setUnlockValue('');
    setDraftProblem(null);
    setWanted(next);
    if (next !== 'existing') return;
    listed.current = true;
    if (!busy) void live.send({ command: 'list_channels', offset: 0, limit: 200 });
  }

  const firstTime = setup && !again;
  const show = (name: string, step: number, body: ReactNode, options: { back?: () => void; wide?: boolean; about?: string } = {}) =>
    <SetupPage name={name} step={firstTime ? step : null} {...options}>
      {body}
      {notice && <Wrong>{notice}</Wrong>}
      {/* Catalogs already on this PC stay readable without signing in; a first configuration has none. */}
      {!firstTime && !busy && <Quiet run={offline}>{t('signIn.offline')}</Quiet>}
    </SetupPage>;

  if (proxying) return show('proxy', STEP.signIn, <ProxyPage done={() => {
    setProxying(false);
    if (!live.status?.running && live.status?.problem) live.start();
  }} />, { back: () => setProxying(false) });
  const proxyLink = <button type="button" className="setup-link" onClick={() => setProxying(true)}>{t('proxy.use')}</button>;
  const blocked = <p className="setup-small setup-under">{t('proxy.blocked')} {proxyLink}</p>;

  if (setup && current === 'welcome') return show('welcome', STEP.welcome,
    <Welcome begin={() => setPage(!apiInfo || apiInfo.source === 'none' ? 'site' : 'codes')} demo={demo} />, { about: t('setup.welcome.about') });

  if (setup && current === 'site') return show('site', STEP.site, <SitePage next={() => setPage('codes')} />, { back: () => setPage('welcome'), wide: true });

  if (keyringWait && !quiet) return show('keyring', STEP.signIn, <Busy title={t('signIn.keyringTitle')}>{t('signIn.keyringHow')}</Busy>);

  if (setup && current === 'codes') return show('codes', STEP.codes,
    <CodesPage codes={codes} change={setCodes} info={apiInfo} refused={refused ?? (needsCredentials && status?.problem ? errorText(status.problem) : null)}
      wait={waitFor(connecting, t('signIn.checking'))} saved={credentialsSaved} />,
    { back: connecting ? undefined : () => setPage('site') });

  // The first poll arrives within milliseconds: nothing to show until then.
  if (!status) return <main className="catalog-launcher" />;

  if (quiet) return quietSlow && !covered ? <WaitScreen text={unread ? undefined : keyringWait ? t('signIn.keyring') : signedIn ? t('archive.waitStart') : t('signIn.connecting')}
    help={(unread || quietLong) && <OpeningHelp unread={unread} offline={offline} proxy={proxy} />} /> : <main className="catalog-launcher" />;

  const toCodes = setup ? () => setPage('codes') : undefined;
  if (!status.running && status.problem && !needsCredentials) return show('notStarted', STEP.signIn,
    <Failed title={t('signIn.notStarted')} error={status.problem}>
      <Go label={t('signIn.retry')} run={live.start} />
      {status.problem.code === 'proxy_not_saved' && <Quiet run={() => setProxying(true)}>{t('proxy.use')}</Quiet>}
    </Failed>, { back: toCodes });

  const scanning = (waiting: boolean) => <>
    <Head title={t('signIn.title')}>{rich('signIn.qr.how', { path: <strong>{t('signIn.qr.path')}</strong> })}</Head>
    <CodeBox snapshot={waiting ? null : snapshot} flow={signIn} late={late} />
  </>;
  // Telegram is starting: the page of the code, which is on its way.
  // The number given meanwhile keeps its page.
  const question = snapshot ? prompt(snapshot.state) ?? (signIn.now.number ? prompts.Phone : undefined) : undefined;
  if (!snapshot || (setup && !signedIn && !question && snapshot.state === 'Parameters')) return setup ? show('signIn', STEP.signIn, scanning(true), { back: toCodes })
    : show('starting', STEP.signIn, slow ? <Busy title={t('signIn.connecting')} /> : null);

  if (question) {
    const refusal = lastAnswer && !lastAnswer.ok && lastAnswer !== earlierAnswer && !answering ? lastAnswer.error : null;
    const label = t(`signIn.${question.key}.label`);
    const wrong = answerMissing ? <Wrong>{t('signIn.fillIn', { field: label })}</Wrong>
      : numberWrong ? <Wrong>{t('answer.phone')}</Wrong>
        : refusal ? <Wrong error={refusal}>{answerProblem(authState!, refusal)}</Wrong>
          : signIn.now.error ? <Wrong error={signIn.now.error}>{errorText(signIn.now.error)}</Wrong> : null;
    const go = <Go label={t(question.key === 'password' ? 'signIn.enter' : 'setup.next')} wait={waitFor(answering, t('signIn.checking'))} />;
    if (question.key === 'phone') {
      if (!byNumber) return show('signIn', STEP.signIn, <>
        {scanning(false)}
        {late ? blocked : <Quiet run={() => setByNumber(true)}>{t('signIn.byNumber')}</Quiet>}
      </>, { back: toCodes });
      return show('number', STEP.signIn, <>
        <Head title={t('signIn.title')}>{t('signIn.phone.intro')}</Head>
        <SetupForm send={submitAnswer} fields={<><PhoneField change={phoneChange} disabled={answering} />{wrong}</>}>{go}</SetupForm>
        <Quiet disabled={answering} run={() => setByNumber(false)}>{t('signIn.byCode')}</Quiet>
        {late && blocked}
      </>, { back: answering ? undefined : () => setByNumber(false) });
    }
    const field = { value: answer, autoComplete: 'off', spellCheck: false, maxLength: 256, disabled: answering, autoFocus: true,
      onChange: (event: { target: { value: string } }) => { setAnswer(event.target.value); setAnswerMissing(false); } };
    return show(question.key, STEP.signIn, <>
      <Head title={t(`signIn.${question.key}.title`)}>{(snapshot.state === 'Code' ? codeSent(snapshot.code_delivery) : null) ?? t(`signIn.${question.key}.intro`)}</Head>
      <SetupForm send={submitAnswer} fields={<>
        <label>{label}{question.type === 'password' ? <PasswordField {...field} />
          : <input type={question.type} inputMode={question.type === 'text' ? 'numeric' : undefined} placeholder={question.key === 'emailAddress' ? t('signIn.emailAddress.example') : undefined} {...field} />}</label>
        {wrong}
      </>}>{go}</SetupForm>
    </>);
  }

  if (!signedIn && ![...passing, 'Ready'].includes(snapshot.state)) return show('unsupported', STEP.signIn,
    <Failed title={t('signIn.unsupportedTitle')} why={t('signIn.unsupported')} error={null} />);
  // The answer was accepted, or Telegram is being reached: nothing to say at once.
  if (!signedIn) return show('signingIn', STEP.signIn, slow ? <Busy title={t(lastPrompt.current ? 'signIn.signingIn' : 'signIn.connecting')} /> : null);

  const nameOf = (id: number | null | undefined) => channels?.find((channel) => channel.chat_id === id)?.title;
  const reading = !!status.rebuild;
  const working = sent ?? busy;
  const asks = unlock ? 'unlock' : adopt ? 'adopt' : emptyChannel ? 'empty' : null;
  // A password refused is told in its page, and goes with it.
  const last = lastStart && lastStart !== setAside && lastStart.command !== 'unlock_archive' ? lastStart : null;
  const now = archivePage({ wanted, busy: working, reading, open: !!vault, last, asks, channels: channels?.length ?? null });
  const catalogRead = working === 'adopt_vault' || (working === 'unlock_archive' && reading);

  // An archive picked in the navigation pane: one loading screen until it is
  // open, unless its result needs an answer (rebuild, empty channel, error).
  const awaitingPick = picked === null || lastStart === baseline;
  if ((chat !== undefined || create !== undefined) && !catalogRead && !unlock
    && (awaitingPick || busy || vault || (last?.ok && !asks))) return <WaitScreen text={t(create !== undefined ? 'archive.waitCreate' : 'archive.openingPicked')} />;
  if (!setup && !catalogRead && !unlock && (vault || (busy && busy !== 'list_channels'))) return <WaitScreen text={busy === 'start' ? t('archive.waitStart')
    : busy === 'create_archive' ? t('archive.waitCreate')
      : busy === 'initialize_channel' ? t('archive.waitInitialize')
        : busy ? `${commandLabel(busy)}…` : t('archive.waitExplorer')} />;

  const toList = () => goTo('existing');
  const title = nameOf(unlock?.chat_id ?? adopt?.chat_id ?? picked);
  const closeOthers = <p className="setup-small">{t('archive.closeOthers')}</p>;
  const offlineNow = snapshot.connection === 'Connecting' && late;

  switch (now) {
    case 'creating': return show(now, STEP.archive, <Busy title={t('archive.creating')}>{t('archive.creatingHint')}</Busy>);
    case 'opening': return show(now, STEP.archive, slow ? <Busy title={title ? t('archive.openingNamed', { title }) : t('archive.opening')} /> : null);
    case 'reading': return show(now, STEP.archive, <>
      <Head title={title ? t('archive.openingNamed', { title }) : t('archive.opening')}>{t('archive.reading')}<br />{t('archive.readingTime')}</Head>
      {status.rebuild && <RebuildBar rebuild={status.rebuild} transfer={status.transfer} bare />}
    </>);
    case 'unlock': {
      const failure = !unlockErrorDismissed && !working && lastStart?.command === 'unlock_archive' && !lastStart.ok ? lastStart.error : null;
      const change = (value: string) => { setUnlockValue(value); setUnlockErrorDismissed(true); };
      return show(recoveryKey ? 'unlockKey' : 'unlock', STEP.archive, <>
        <Head title={title ? t('archive.openNamed', { title }) : t('archive.unlockTitle')}>{t(recoveryKey ? 'archive.unlockKey' : 'archive.unlockPassword')}</Head>
        <SetupForm send={() => {
          if (!unlock!.genesis_hash || !unlockValue.trim() || working) return;
          setUnlockErrorDismissed(false);
          // The page asks to close the others first: opening confirms it.
          ask({ command: 'unlock_archive', confirm_chat_id: unlock!.chat_id, genesis_hash: unlock!.genesis_hash,
            recovery_key: recoveryKey, previous_writer_stopped: unlock!.rebuild, value: unlockValue });
        }} fields={<>
          <label>{t(recoveryKey ? 'archiveEncryption.recovery' : 'archiveEncryption.password')}
            <PasswordField autoComplete={recoveryKey ? 'off' : 'current-password'} maxLength={1024} spellCheck={false} placeholder={recoveryKey ? 'AGE-SECRET-KEY-PQ-1…' : undefined}
              value={unlockValue} disabled={!!working} autoFocus onChange={(event) => change(event.target.value)} /></label>
          {failure && (failure.code === 'archive_unlock_failed' ? <Wrong>{t(recoveryKey ? 'archive.wrongKey' : 'archive.wrongPassword')}</Wrong> : <Wrong error={failure}>{errorText(failure)}</Wrong>)}
        </>}>
          {unlock!.rebuild && closeOthers}
          <Go label={t('archive.open')} disabled={!unlock!.genesis_hash || !unlockValue.trim()} wait={waitFor(!!working, t('archive.openingNow'))} />
        </SetupForm>
        <Quiet disabled={!!working} run={() => { setRecoveryKey(!recoveryKey); change(''); }}>{t(recoveryKey ? 'archive.usePassword' : 'archive.useRecoveryKey')}</Quiet>
      </>, { back: working ? undefined : toList });
    }
    case 'adopt': return show(now, STEP.archive, <>
      <Head title={title ? t('archive.openNamed', { title }) : t('archive.openThis')}>{t('archive.rebuildText')}</Head>
      {closeOthers}
      <Go label={t('archive.open')} disabled={!adopt!.genesis_hash} run={() => ask({ command: 'adopt_vault', confirm_chat_id: adopt!.chat_id, genesis_hash: adopt!.genesis_hash })} />
    </>, { back: toList });
    case 'empty': return show(now, STEP.archive, <>
      <Head title={t('archive.emptyTitle')}>{t('archive.emptyText')}</Head>
      <p className="setup-small">{t('archive.emptyHint')}</p>
      <Go label={t('archive.useAsArchive')} run={() => { pickArchive(emptyChannel!.chat_id); ask({ command: 'initialize_channel', chat_id: emptyChannel!.chat_id }); }} />
    </>, { back: toList });
    case 'failed': {
      const creation = last!.command === 'create_archive';
      const retry = () => { if (creation) createArchive(draft); else if (picked) choose(picked); else ask({ command: 'start' }); };
      const retriable = creation || worthRetrying(last!.error?.code);
      return show(now, STEP.archive, <Failed title={t(creation ? 'archive.failedCreate' : 'archive.failedOpen')} error={last!.error}>
        {retriable ? <Go label={t('signIn.retry')} run={retry} /> : <Go label={t('archive.otherChannel')} run={toList} />}
        {retriable && !creation && <Quiet run={toList}>{t('archive.otherChannel')}</Quiet>}
        {!!picked && snapshot.saved_selection && snapshot.saved_selection.chat_id !== picked
          && <Quiet run={() => ask({ command: 'start' })}>{t('archive.retrySaved')}</Quiet>}
      </Failed>, { back: creation ? () => goTo('name') : toList });
    }
    case 'name': return show(now, STEP.archive, <>
      <Head title={t('archive.nameTitle')}>{t('archive.nameIntro')}</Head>
      <SetupForm send={nameChosen} fields={<>
        <label>{t('archive.name')}<input value={draft.title} maxLength={128} spellCheck={false} autoFocus onChange={(event) => setDraft({ ...draft, title: event.target.value })} /></label>
        <div className="setup-protect"><div><strong id="setup-protect">{t('archive.protect')}</strong><p className="setup-small" id="setup-protect-hint">{t('archive.protectHint')}</p></div>
          <button type="button" className="switch" role="switch" aria-checked={draft.secret} aria-labelledby="setup-protect" aria-describedby="setup-protect-hint"
            onClick={() => setDraft({ ...draft, secret: !draft.secret, password: '', repeat: '', key: '' })}><span /></button></div>
      </>}><Go label={t(draft.secret ? 'setup.next' : 'archive.createArchive')} disabled={!draft.title.trim()} /></SetupForm>
    </>, { back: () => goTo('choose') });
    case 'password': {
      const type = (next: Partial<NewArchive>) => { setDraftProblem(null); setDraft({ ...draft, ...next }); };
      return show(now, STEP.archive, <>
        <Head title={t('archive.passwordTitle')}>{t('archive.passwordIntro')}</Head>
        <SetupForm send={passwordChosen} fields={<>
          <label>{t('archiveEncryption.password')}<PasswordField autoComplete="new-password" maxLength={1024} value={draft.password} disabled={making} autoFocus onChange={(event) => type({ password: event.target.value })} /></label>
          <label>{t('archiveEncryption.repeat')}<PasswordField autoComplete="new-password" maxLength={1024} value={draft.repeat} disabled={making} onChange={(event) => type({ repeat: event.target.value })} /></label>
          {draftProblem && <Wrong>{t(`archiveEncryption.${draftProblem}`)}</Wrong>}
        </>}><Go label={t('setup.next')} wait={making ? { slow: false, text: '' } : null} /></SetupForm>
      </>, { back: () => goTo('name') });
    }
    case 'recovery': return show(now, STEP.archive, <>
      <Head title={t('archive.recoveryTitle')}>{t('archive.recoveryIntro')}</Head>
      <RecoveryCard value={draft.key} title={draft.title.trim()} />
      <p className="setup-small">{t('archive.recoveryKeep')}</p>
      <Go label={t('archive.recoverySaved')} run={() => createArchive(draft)} />
    </>, { back: () => goTo('password') });
    case 'loading': {
      const failure = lastList && !lastList.ok && !working ? lastList.error : null;
      if (failure) return show('notListed', STEP.archive, <Failed title={t('archive.notListed')} error={failure}><Go label={t('signIn.retry')} run={toList} /></Failed>, { back: () => goTo('choose') });
      return show('existing', STEP.archive, <>
        <Head title={t('archive.whichOne')}>{t('archive.loadingChannels')}</Head>
        <GhostList label={t('archive.loadingChannels')} />
        {offlineNow && blocked}
      </>, { back: () => goTo('choose') });
    }
    case 'existing': return show(now, STEP.archive, <>
      <Head title={t('archive.whichOne')}>{t('archive.yourChannels')}</Head>
      <ChannelList channels={channels!} online={snapshot.connection === 'Ready'} opening={working === 'start' ? picked : null} pick={choose} />
    </>, { back: working === 'start' ? undefined : () => goTo('choose') });
    case 'none': return show(now, STEP.archive, <>
      <Head title={t('archive.noChannelsTitle')}>{t('archive.noChannels')}</Head>
      <Go label={t('archive.createNew')} run={() => goTo('name')} />
    </>, { back: () => goTo('choose') });
    case 'choose': return show(now, STEP.choose, <ChoosePage create={() => goTo('name')} open={toList}>{offlineNow && blocked}</ChoosePage>);
  }
}
