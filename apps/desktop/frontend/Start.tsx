import { invoke } from '@tauri-apps/api/core';
import { useArchiveEncryption, type Encryption } from './ArchiveEncryption';
import { Loader2 } from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import type { Source } from './CatalogExplorer';
import { PhoneField } from './PhoneField';
import { t as translate, useI18n } from './i18n';
import { ErrorDetails, ErrorMessage, errorText, type UserError } from './i18n/errors';
import { CREDENTIALS_FORM, CredentialsPage, loadApiInfo, ReadyPage, SetupFrame, STEP, useDelayed, useKeyringWait, Welcome, type ApiInfo, type StepButton } from './Setup';
import { commandLabel, type Finished, type Live } from './live';
import { HELP, OpeningHelp, proxyUnread, WaitScreen } from './OpeningScreen';
import { PasswordField } from './PasswordField';
import { ProxyOffer } from './ProxySettings';
import { RebuildBar } from './RebuildBar';
import { numberLooksRight, passing, questionState } from './signIn';
import { SignInPage, useSignIn } from './SignInPage';

/** The sign-in states that ask the user for a value, with their dictionary key and field type. */
const promptSteps: Record<string, { key: 'phone' | 'code' | 'password' | 'emailAddress' | 'emailCode'; type: string }> = {
  Phone: { key: 'phone', type: 'tel' },
  Code: { key: 'code', type: 'text' },
  Password: { key: 'password', type: 'password' },
  EmailAddress: { key: 'emailAddress', type: 'email' },
  EmailCode: { key: 'emailCode', type: 'text' },
};

type Prompt = { title: string; intro: string; label: string; type: string; hint: string; submit: string };

/** One step of the sign-in, in the current language: a title, why it is asked, the field and a hint. */
function prompt(state: string): Prompt | undefined {
  const step = promptSteps[questionState(state)];
  if (!step) return undefined;
  const base = `signIn.${step.key}` as const;
  return {
    title: translate(`${base}.title`), intro: translate(`${base}.intro`),
    label: translate(`${base}.label`), type: step.type, hint: translate(`${base}.hint`), submit: translate(`${base}.submit`),
  };
}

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

type ChannelRow = { chat_id: number; title: string };
type Adopt = { chat_id: number; genesis_hash: string | null };
type Unlock = Adopt & { rebuild: boolean };

const archiveCommands = ['start', 'adopt_vault', 'create_archive', 'initialize_channel', 'unlock_archive'];
const ANSWER_FORM = 'start-answer';
const ARCHIVE_FORM = 'setup-archive';
const UNLOCK_FORM = 'setup-archive-unlock';

function Card({ children }: { children: ReactNode }) {
  return <main className="catalog-launcher"><section className="catalog-card start-card">
    <p className="section-label">GramVault</p>
    {children}
  </section></main>;
}

function Waiting({ text }: { text: string }) {
  return <p className="waiting" role="status"><Loader2 aria-hidden="true" />{text}</p>;
}

/**
 * From launch to an open vault with as few questions as possible: the
 * session starts by itself, sign-in asks one value at a time, the saved
 * channel is reopened without asking, otherwise the user picks a channel.
 * The first configuration (no credentials, sign-in, first archive) runs in
 * the setup frame with its sections; reopening and changing archive stay
 * single cards. `chat` opens an archive picked in the navigation pane;
 * `create` creates one named in the New archive dialog. `waits` is told
 * whether there is nothing to show yet; `covered`: the opening is over the
 * window meanwhile.
 */
export function Start({ live, ready, offline, proxy, demo, pick = false, chat, create, takeEncryption, credentialsFirst = false, covered = false, waits }: { live: Live; ready: (source: Source) => void; offline: () => void; proxy?: () => void; demo?: () => void; pick?: boolean; chat?: number; create?: string; takeEncryption?: () => Encryption | undefined; credentialsFirst?: boolean; covered?: boolean; waits?: (waits: boolean) => void }) {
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
  const [title, setTitle] = useState('GramVault');
  const [confirmCreate, setConfirmCreate] = useState(false);
  const protection = useArchiveEncryption();
  const [unlockValue, setUnlockValue] = useState('');
  const [recoveryKey, setRecoveryKey] = useState(false);
  const [writerStopped, setWriterStopped] = useState(false);
  const [unlockErrorDismissed, setUnlockErrorDismissed] = useState(false);
  const [choice, setChoice] = useState<'new' | number>('new');
  // Pages of the setup before the session: welcome and credentials.
  const [page, setPage] = useState<'welcome' | 'credentials' | null>(credentialsFirst ? 'credentials' : null);
  const [apiInfo, setApiInfo] = useState<ApiInfo | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [readySource, setReadySource] = useState<Source | null>(null);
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
    setWriterStopped(false);
    setUnlockErrorDismissed(false);
  }, [unlockStart?.id]);
  const emptyChannel = asking ? (lastStart.result as { empty_channel?: { chat_id: number } }).empty_channel ?? null : null;
  const listing = live.lastOk.list_channels?.result as { channels: ChannelRow[]; not_owned?: number } | undefined;
  const channels = listing?.channels ?? null;
  const notOwned = listing?.not_owned ?? 0;
  const needsCredentials = !!status?.needsCredentials && !saved;

  // While changing channel the archive still open does not count: only the
  // successful result of the pick does.
  const vaultOpen = !!snapshot?.vault_open && (!pick || (picked !== null && !!lastStart?.ok && lastStart !== baseline && !busy));

  // The first configuration keeps its frame until the archive is open.
  if (!pick && chat === undefined && (credentialsFirst || needsCredentials || (snapshot && prompt(snapshot.state))
    || (signedIn && !snapshot?.saved_selection && !vaultOpen))) setupLatch.current = true;
  const setup = setupLatch.current;
  const current = page ?? (needsCredentials ? (status?.problem ? 'credentials' : 'welcome') : null);

  const signIn = useSignIn(live, current === null);

  useEffect(() => {
    if (current === 'credentials') void loadApiInfo().then(setApiInfo, () => setApiInfo(null));
  }, [current]);

  // Telegram refused the credentials at sign-in, to the code or to the
  // number: back to their page.
  const lastSignIn = results.find((item) => item.command === 'answer' || item.command === 'sign_in_qr');
  useEffect(() => {
    if (!lastSignIn || lastSignIn.ok || lastSignIn === handledRefusal.current || lastSignIn.error?.code !== 'api_credentials_refused') return;
    handledRefusal.current = lastSignIn;
    if (setup) { setRefused(translate('errors.api_credentials_refused')); setPage('credentials'); }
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

  // The vault is open: hand over to Explorer with its catalog. The setup
  // shows its last page first.
  const vault = vaultOpen ? snapshot?.selection?.vault_id ?? null : null;
  useEffect(() => {
    if (!vault) return;
    let active = true;
    void invoke<Source[]>('catalog_sources').then((list) => {
      const source = list.find((item) => item.vault === vault);
      if (!active || !source) return;
      if (setup) setReadySource(source);
      else ready(source);
    }, () => undefined);
    return () => { active = false; };
  }, [vault, ready, setup]);

  // The setup never swaps to a page that only waits: the page stays and its
  // button shows the wait, and only after half a second (short waits show
  // nothing at all).
  const promptShown = !!snapshot && !!prompt(snapshot.state);
  const starting = !!status && !status.running && !status.problem;
  const signingIn = !!status?.running && !signedIn && !promptShown;
  const vaultPending = setup && !!vault && !readySource;
  const slow = useDelayed(connecting || starting || signingIn || vaultPending || !!signIn.now.number || (!!busy && busy !== 'list_channels' && !busy.startsWith('sign_in_')));
  const channelsSlow = useDelayed(signedIn && channels === null);
  const keyringWait = useKeyringWait(live);
  /** The button of a page waiting for Telegram: plain at first, then a spinner and what is happening. */
  const waitButton = (label: string, text: string): StepButton => slow ? { label: text, busy: true } : { label, disabled: true };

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
    pickArchive(0);
    void live.send({ command: 'create_archive', title: create, description: t('archive.channelDescription'), encryption: takeEncryption?.() });
  });

  // The number can be typed while the code is asked for.
  const answering = !!signIn.now.number || (!!busy && !busy.startsWith('sign_in_'));

  function submitAnswer(event: FormEvent) {
    event.preventDefault();
    if (!snapshot || answering) return;
    if (!answer.trim()) { setAnswerMissing(true); return; }
    // The number stays in its field, to correct it if it is refused.
    if (authState === 'Phone') {
      if (numberLooksRight(answer)) signIn.submit(answer.trim());
      else setNumberWrong(true);
      return;
    }
    void live.send({ command: 'answer', generation: snapshot.generation, value: answer }).then((queued) => { if (queued) setAnswer(''); });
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
    void live.send({ command: 'start', chat_id: chat });
  }

  function createArchive(event: FormEvent) {
    event.preventDefault();
    if (!title.trim() || !protection.ready) return;
    if (!confirmCreate) { setConfirmCreate(true); return; }
    setConfirmCreate(false);
    // A new archive counts as the pick while changing channel.
    pickArchive(0);
    // The channel description is written in the user's language.
    void live.send({ command: 'create_archive', title: title.trim(), description: t('archive.channelDescription'), encryption: protection.encryption })
      .then((queued) => { if (queued) protection.clear(); });
  }

  function submitArchive(event: FormEvent) {
    if (choice === 'new') { createArchive(event); return; }
    event.preventDefault();
    choose(choice);
  }

  function showChannels() {
    setSetAside(unlock ? unlockStart : lastStart);
    setUnlockValue('');
    listed.current = true;
    void live.send({ command: 'list_channels', offset: 0, limit: 200 });
  }

  /** One page: a setup section, or a single card outside the setup. */
  function show(step: number, heading: string, body: ReactNode, next?: StepButton, back?: StepButton) {
    if (setup) return <SetupFrame step={step} title={heading} next={next} back={back}>{body}</SetupFrame>;
    return <Card>
      <h1>{heading}</h1>
      {body}
      {(next || back) && <div className="actions" key={heading}>
        {next && <button className="action primary" type={next.form ? 'submit' : 'button'} form={next.form} disabled={next.disabled} onClick={next.run}>{next.label}</button>}
        {back && <button className="action" type="button" disabled={back.disabled} onClick={back.run}>{back.label}</button>}
      </div>}
    </Card>;
  }

  // Read-only browsing of catalogs already on this PC; a first configuration
  // has none, so the setup does not offer it.
  const offlineLink = setup ? null : <button className="link-button" onClick={offline}>{t('signIn.offline')}</button>;

  if (setup && current === 'welcome') return show(STEP.welcome, t('setup.welcome.title'), <Welcome demo={demo} />,
    { label: t('setup.next'), run: () => setPage('credentials') });

  if (setup && current === 'credentials') return show(STEP.credentials, t('setup.credentials.title'),
    <CredentialsPage info={apiInfo} refused={refused ?? (needsCredentials && status?.problem ? errorText(status.problem) : null)} saved={credentialsSaved} />,
    connecting ? waitButton(t('setup.next'), t('setup.credentials.connecting')) : { label: t('setup.next'), form: CREDENTIALS_FORM },
    { label: t('setup.back'), run: () => setPage('welcome'), disabled: connecting });

  // The first poll arrives within milliseconds: nothing to show until then.
  if (!status) return <main className="catalog-launcher" />;

  if (quiet) return quietSlow && !covered ? <WaitScreen text={unread ? undefined : keyringWait ? t('signIn.keyring') : signedIn ? t('archive.waitStart') : t('signIn.connecting')}
    help={(unread || quietLong) && <OpeningHelp unread={unread} offline={offline} proxy={proxy} />} /> : <main className="catalog-launcher" />;

  // Telegram is starting: in the setup, the sign-in page without its field yet.
  if (setup && ((!status.running && !status.problem) || !snapshot)) return show(STEP.signIn, t('signIn.phone.title'),
    slow ? <Waiting text={keyringWait ? t('signIn.keyring') : t('signIn.connecting')} /> : null);

  if ((!status.running && !status.problem) || needsCredentials) return show(STEP.signIn, t('signIn.starting'), <Waiting text={keyringWait ? t('signIn.keyring') : t('signIn.startingApp')} />);

  if (!status.running) return show(STEP.signIn, t('signIn.notStarted'),
    <><ErrorMessage error={status.problem} />
      {status.problem?.code === 'proxy_not_saved' && <button type="button" className="link-button" onClick={proxy}>{t('proxy.use')}</button>}
      {offlineLink}</>,
    { label: t('signIn.retry'), run: live.start }, setup ? { label: t('signIn.credentials'), run: () => setPage('credentials') } : undefined);

  if (!snapshot) return show(STEP.signIn, t('signIn.connection'), <><Waiting text={t('signIn.connecting')} />{offlineLink}</>);

  const question = prompt(snapshot.state);
  if (question) {
    const refusal = lastAnswer && !lastAnswer.ok && lastAnswer !== earlierAnswer && !signIn.now.number ? lastAnswer.error : null;
    const problems = <>
      {answerMissing && <p role="alert" className="start-error">{t('signIn.fillIn', { field: question.label })}</p>}
      {numberWrong && <p role="alert" className="start-error">{t('answer.phone')}</p>}
      {refusal && <div role="alert" className="start-error"><p>{answerProblem(authState!, refusal)}</p><ErrorDetails error={refusal} /></div>}
      <ErrorMessage error={signIn.now.error} />
      {notice && <p role="alert">{notice}</p>}
      <ErrorMessage error={lastStart?.error} />
    </>;
    const next: StepButton = answering ? waitButton(question.submit, t('signIn.checking')) : { label: question.submit, form: ANSWER_FORM };
    if (authState === 'Phone') return show(STEP.signIn, question.title, <>
      <SignInPage live={live} flow={signIn}>
        <p>{question.intro}</p>
        <form id={ANSWER_FORM} className="telegram-form" onSubmit={submitAnswer}>
          <div className="phone-label"><span>{question.label}</span><PhoneField change={phoneChange} disabled={answering} /></div>
          <p className="hint">{question.hint}</p>
        </form>
        <ProxyOffer className="hint" open={proxy} />
        {problems}
      </SignInPage>
      {offlineLink}
    </>, next, setup ? { label: t('setup.back'), run: () => setPage('credentials'), disabled: answering } : undefined);
    return show(STEP.signIn, question.title, <>
      <p>{(snapshot.state === 'Code' ? codeSent(snapshot.code_delivery) : null) ?? question.intro}</p>
      <form id={ANSWER_FORM} className="telegram-form" onSubmit={submitAnswer}>
        <label>{question.label}
          {question.type === 'password'
            ? <PasswordField value={answer} autoComplete="off" spellCheck={false} maxLength={256}
              onChange={(event) => { setAnswer(event.target.value); setAnswerMissing(false); }} disabled={answering} autoFocus />
            : <input type={question.type} value={answer} autoComplete="off" spellCheck={false} maxLength={256}
              onChange={(event) => { setAnswer(event.target.value); setAnswerMissing(false); }} disabled={answering} autoFocus />}
        </label>
        <p className="hint">{question.hint}</p>
      </form>
      {problems}
      {/* Catalogs already on this PC stay readable without signing in. */}
      {offlineLink}
    </>, next);
  }

  // Answer accepted, next state on its way: the setup keeps the last question.
  const asked = lastPrompt.current ? prompt(lastPrompt.current) : undefined;
  if (setup && !signedIn && asked && snapshot.state === 'Ready') return show(STEP.signIn, asked.title,
    <p>{asked.intro}</p>, waitButton(asked.submit, t('signIn.signingIn')));

  if (!signedIn) return show(STEP.signIn, t('signIn.connection'), <>
    {prompt(snapshot.state) === undefined && ![...passing, 'Ready'].includes(snapshot.state)
      ? <p>{t('signIn.unsupported')}</p>
      : <Waiting text={t('signIn.connecting')} />}
    {offlineLink}
  </>);

  // An archive picked in the navigation pane: one loading screen until it is
  // open, unless its result needs an answer (rebuild, empty channel, error).
  const awaitingPick = picked === null || lastStart === baseline;
  if ((chat !== undefined || create !== undefined) && !unlock && (awaitingPick || busy || vault || (lastStart?.ok && lastStart !== setAside && !adopt && !emptyChannel))) return <WaitScreen text={create !== undefined ? t('archive.waitCreate') : t('archive.openingPicked')}>
    {busy === 'adopt_vault' && status?.rebuild && <RebuildBar rebuild={status.rebuild} transfer={status.transfer} />}
  </WaitScreen>;

  if (setup && vault) return show(STEP.ready, t('setup.ready.title'), <ReadyPage />,
    readySource ? { label: t('setup.ready.open'), run: () => ready(readySource) } : waitButton(t('setup.ready.open'), t('setup.ready.opening')));

  // Re-reading the channel list keeps the list on screen instead of a wait.
  const waiting = busy === 'list_channels' && channels !== null ? null : busy;
  if (!setup && !unlock && (waiting || vault)) return <WaitScreen text={busy === 'start' ? t('archive.waitStart')
    : busy === 'create_archive' ? t('archive.waitCreate')
      : busy === 'initialize_channel' ? t('archive.waitInitialize')
        : busy ? `${commandLabel(busy)}…` : t('archive.waitExplorer')}>
    {busy === 'adopt_vault' && status?.rebuild && <RebuildBar rebuild={status.rebuild} transfer={status.transfer} />}
  </WaitScreen>;

  if (unlock) {
    const canUnlock = !!unlock.genesis_hash && !!unlockValue.trim() && (!unlock.rebuild || writerStopped);
    return show(STEP.archive, t('archive.unlockTitle'), <form id={UNLOCK_FORM} className="telegram-form"
      onSubmit={(event) => {
        event.preventDefault();
        if (!canUnlock || busy) return;
        setUnlockErrorDismissed(false);
        void live.send({
          command: 'unlock_archive', confirm_chat_id: unlock.chat_id, genesis_hash: unlock.genesis_hash,
          recovery_key: recoveryKey, previous_writer_stopped: writerStopped, value: unlockValue,
        }).then((queued) => { if (queued) setUnlockValue(''); });
      }}>
      <p>{t(unlock.rebuild ? 'archive.unlockRebuild' : 'archive.unlockLocal')}</p>
      <label>{t(recoveryKey ? 'archiveEncryption.recovery' : 'archiveEncryption.password')}
        <PasswordField autoComplete={recoveryKey ? 'off' : 'current-password'} maxLength={1024}
          value={unlockValue} disabled={!!busy} onChange={(event) => {
            setUnlockValue(event.target.value);
            setUnlockErrorDismissed(true);
          }} />
      </label>
      <div className="actions"><button type="button" className="action" disabled={!!busy} onClick={() => {
        setRecoveryKey(!recoveryKey);
        setUnlockValue('');
        setUnlockErrorDismissed(true);
      }}>{t(recoveryKey ? 'archive.usePassword' : 'archive.useRecoveryKey')}</button></div>
      {unlock.rebuild && <label className="archive-unlock-confirm">
        <input type="checkbox" checked={writerStopped} disabled={!!busy} onChange={(event) => setWriterStopped(event.target.checked)} />
        {t('archive.confirmWriterStopped')}
      </label>}
      {busy === 'unlock_archive' && status?.rebuild && <RebuildBar rebuild={status.rebuild} transfer={status.transfer} />}
      {!unlockErrorDismissed && lastStart?.command === 'unlock_archive' && !lastStart.ok && <ErrorMessage error={lastStart.error} />}
      {notice && <p role="alert">{notice}</p>}
    </form>, busy === 'unlock_archive' ? waitButton(t('archive.unlock'), t('archive.unlocking'))
      : { label: t('archive.unlock'), form: UNLOCK_FORM, disabled: !canUnlock || !!busy },
    { label: t('archive.otherChannel'), run: showChannels, disabled: !!busy });
  }

  if (adopt) return show(STEP.archive, t('archive.rebuildTitle'), <>
    <p>{t('archive.rebuildText')}</p>
    <p className="hint">{t('archive.rebuildHint')}</p>
    {busy === 'adopt_vault' && status?.rebuild && <RebuildBar rebuild={status.rebuild} transfer={status.transfer} />}
  </>, busy === 'adopt_vault' ? waitButton(t('archive.rebuild'), t('archive.rebuilding'))
    : { label: t('archive.rebuild'), disabled: !adopt.genesis_hash || !!busy, run: () => void live.send({ command: 'adopt_vault', confirm_chat_id: adopt.chat_id, genesis_hash: adopt.genesis_hash }) },
  { label: t('archive.otherChannel'), run: showChannels, disabled: !!busy });

  if (emptyChannel) return show(STEP.archive, t('archive.emptyTitle'), <>
    <p>{t('archive.emptyText')}</p>
    <p className="hint">{t('archive.emptyHint')}</p>
  </>, busy === 'initialize_channel' ? waitButton(t('archive.useAsArchive'), t('archive.preparingNow'))
    : { label: t('archive.useAsArchive'), disabled: !!busy, run: () => { pickArchive(emptyChannel.chat_id); void live.send({ command: 'initialize_channel', chat_id: emptyChannel.chat_id }); } },
  { label: t('archive.otherChannel'), run: showChannels, disabled: !!busy });

  const archiveError = lastStart && !lastStart.ok && <ErrorMessage error={lastStart.error}
    prefix={lastStart.command === 'create_archive' ? t('archive.failedCreate') : lastStart.command === 'initialize_channel' ? t('archive.failedPrepare') : t('archive.failedOpen')} />;
  const retrySaved = lastStart && !lastStart.ok && snapshot.saved_selection && <div className="actions"><button className="action" type="button" onClick={() => void live.send({ command: 'start' })}>{t('archive.retrySaved')}</button></div>;
  const createHint = confirmCreate
    ? <p className="hint">{t('archive.createConfirmHint', { title: title.trim() })}</p>
    : <p className="hint">{t('archive.createHint')}</p>;
  const channelList = channels === null ? <Waiting text={t('archive.loadingChannels')} />
    : channels.length === 0 ? <p>{notOwned ? t('archive.noChannelsExcluded', { count: notOwned }) : t('archive.noChannels')}</p>
      : null;

  // The same page in the first configuration and when an archive could not
  // be opened (outside the setup it is a single card, with the offline link).
  return show(STEP.archive, t('archive.chooseTitle'), <form id={ARCHIVE_FORM} className="telegram-form" onSubmit={submitArchive}>
    <p>{t('archive.chooseIntro')}</p>
    <label className="setup-choice">
      <input type="radio" name="archive" checked={choice === 'new'} onChange={() => setChoice('new')} />
      <span><strong>{t('archive.createNew')}</strong>{t('archive.createNewHint')}</span>
    </label>
    {choice === 'new' && <div className="setup-choice-detail">
      <label>{t('archive.channelName')}
        <input value={title} maxLength={128} spellCheck={false} onChange={(event) => { setTitle(event.target.value); setConfirmCreate(false); }} />
      </label>
      {createHint}
      {protection.fields}
    </div>}
    <label className="setup-choice">
      <input type="radio" name="archive" checked={choice !== 'new'} disabled={!channels?.length}
        onChange={() => { if (channels?.length) { setChoice(channels[0].chat_id); setConfirmCreate(false); protection.clear(); } }} />
      <span><strong>{t('archive.useExisting')}{channelsSlow && <span className="setup-loading" role="status"><Loader2 aria-hidden="true" />{t('archive.loadingInline')}</span>}</strong>
        {t('archive.useExistingHint')}</span>
    </label>
    {choice !== 'new' && channels && <ul className="channel-list setup-choice-detail">{channels.map((channel) => <li key={channel.chat_id}>
      <button type="button" className="action" aria-pressed={choice === channel.chat_id} onClick={() => setChoice(channel.chat_id)}>{channel.title}</button>
    </li>)}</ul>}
    {channels?.length === 0 && channelList}
    {archiveError}
    {retrySaved}
    {notice && <p role="alert">{notice}</p>}
    {!setup && offlineLink}
    {snapshot.connection === 'Connecting' && <ProxyOffer className="hint" open={proxy} />}
  </form>, busy === 'create_archive' ? waitButton(t('setup.next'), t('archive.creatingNow'))
    : busy === 'start' ? waitButton(t('archive.open'), t('archive.openingNow'))
      : { label: choice !== 'new' ? t('archive.open') : confirmCreate ? t('archive.confirmCreate') : t('setup.next'), form: ARCHIVE_FORM, disabled: choice === 'new' && (!title.trim() || !protection.ready) },
  confirmCreate ? { label: t('archive.cancel'), run: () => setConfirmCreate(false) } : undefined);
}
