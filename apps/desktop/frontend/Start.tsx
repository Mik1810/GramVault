import { invoke } from '@tauri-apps/api/core';
import { Loader2 } from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import type { Source } from './CatalogExplorer';
import { PhoneField } from './PhoneField';
import { useI18n } from './i18n';
import { CREDENTIALS_FORM, CredentialsPage, loadApiInfo, ReadyPage, SetupFrame, STEP, useDelayed, Welcome, type ApiInfo, type StepButton } from './Setup';
import { labels, type Finished, type Live } from './live';

/** One step of the sign-in: a title, why it is asked, the field and a hint. */
const prompts: Record<string, { title: string; intro: string; note?: string; label: string; type: string; hint: string; submit: string }> = {
  Phone: {
    title: 'Accedi con Telegram',
    intro: 'I tuoi file, in un canale privato del tuo account Telegram.',
    note: 'Accedi una volta: la sessione resta su questo PC.',
    label: 'Numero di telefono', type: 'tel', hint: 'Telegram ti invierà un codice per confermare l’accesso.', submit: 'Avanti',
  },
  Code: {
    title: 'Inserisci il codice',
    intro: 'Telegram ti ha inviato un codice di accesso.',
    label: 'Codice', type: 'text', hint: 'Non condividerlo con nessuno: serve solo a te per entrare.', submit: 'Accedi',
  },
  Password: {
    title: 'Verifica in due passaggi',
    intro: 'Il tuo account Telegram è protetto da una password aggiuntiva.',
    label: 'Password', type: 'password', hint: 'È la password che hai scelto su Telegram, non il codice appena ricevuto.', submit: 'Accedi',
  },
  EmailAddress: {
    title: 'Email di accesso',
    intro: 'Telegram chiede un indirizzo email per proteggere l’accesso.',
    label: 'Indirizzo email', type: 'email', hint: 'Riceverai lì un codice di conferma.', submit: 'Avanti',
  },
  EmailCode: {
    title: 'Codice via email',
    intro: 'Telegram ti ha inviato un codice per email.',
    label: 'Codice', type: 'text', hint: 'Controlla anche la cartella dello spam.', submit: 'Accedi',
  },
};

const API_REFUSED = 'Telegram non accetta queste credenziali API. Controlla api_id e api_hash su my.telegram.org, oppure crea una nuova app.';

/**
 * A refused answer, in the user's words. TDLib's description is redacted on
 * purpose (it may echo the input), so the step and the error code decide.
 */
function answerProblem(state: string, error: string | null): string {
  if (error?.includes('ApiCredentials')) return API_REFUSED;
  if (error?.includes('TDLib error 429')) return 'Troppi tentativi: aspetta qualche minuto e riprova.';
  if (!error?.includes('TDLib error 400')) return error ? `Telegram non ha accettato la risposta: ${error}` : 'Telegram non ha accettato la risposta.';
  switch (state) {
    case 'Phone': return 'Numero non valido: controlla il prefisso e il numero.';
    case 'Code': case 'EmailCode': return 'Codice non corretto o scaduto: controlla e riprova.';
    case 'Password': return 'Password non corretta: riprova.';
    case 'EmailAddress': return 'Indirizzo email non valido.';
    default: return 'Telegram non ha accettato la risposta.';
  }
}

const deliveries: Record<string, string> = {
  Telegram: 'nell’app Telegram su un altro dispositivo', Sms: 'via SMS', Call: 'con una chiamata',
  FlashCall: 'con una chiamata breve', MissedCall: 'con una chiamata persa', Fragment: 'tramite Fragment',
};

type ChannelRow = { chat_id: number; title: string };
type Adopt = { chat_id: number; genesis_hash: string | null };

const archiveCommands = ['start', 'adopt_vault', 'create_archive', 'initialize_channel'];
const ANSWER_FORM = 'start-answer';
const ARCHIVE_FORM = 'setup-archive';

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
 * single cards.
 */
export function Start({ live, ready, offline, pick = false, chat, credentialsFirst = false }: { live: Live; ready: (source: Source) => void; offline: () => void; pick?: boolean; chat?: number; credentialsFirst?: boolean }) {
  const { status, results, notice } = live;
  const { t } = useI18n();
  // A stopped session (after logout, say) leaves its last state behind: ignore it.
  const snapshot = status?.running ? status.snapshot ?? null : null;
  const [answer, setAnswer] = useState('');
  const [answerMissing, setAnswerMissing] = useState(false);
  const [picked, setPicked] = useState<number | null>(null);
  // The last archive result seen when the user picked: only a newer one
  // tells that the archive picked is the one now open.
  const [baseline, setBaseline] = useState<Finished | undefined>(undefined);
  const [title, setTitle] = useState('GramVault');
  const [confirmCreate, setConfirmCreate] = useState(false);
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
  const authState = snapshot?.state ?? null;
  useEffect(() => { setAnswer(''); setAnswerMissing(false); }, [authState]);
  const phoneChange = useCallback((value: string) => { setAnswer(value); if (value) setAnswerMissing(false); }, []);
  // The last sign-in question shown: while Telegram checks the answer and
  // the next state arrives, the setup keeps that page instead of a wait page.
  const lastPrompt = useRef<string | null>(null);
  if (snapshot && prompts[snapshot.state]) lastPrompt.current = snapshot.state;
  if (signedIn) lastPrompt.current = null;
  const lastStart = results.find((item) => archiveCommands.includes(item.command));
  const lastAnswer = results.find((item) => item.command === 'answer');
  // `Scegli un altro canale` sets aside the question of this result.
  const [setAside, setSetAside] = useState<Finished | undefined>(undefined);
  const asking = lastStart?.ok && lastStart.command === 'start' && lastStart !== setAside;
  const adopt = asking ? (lastStart.result as { needs_adopt?: Adopt }).needs_adopt ?? null : null;
  const emptyChannel = asking ? (lastStart.result as { empty_channel?: { chat_id: number } }).empty_channel ?? null : null;
  const listing = live.lastOk.list_channels?.result as { channels: ChannelRow[]; not_owned?: number } | undefined;
  const channels = listing?.channels ?? null;
  const notOwned = listing?.not_owned ?? 0;
  const needsCredentials = !!status?.needsCredentials && !saved;

  // While changing channel the archive still open does not count: only the
  // successful result of the pick does.
  const vaultOpen = !!snapshot?.vault_open && (!pick || (picked !== null && !!lastStart?.ok && lastStart !== baseline && !busy));

  // The first configuration keeps its frame until the archive is open.
  if (!pick && chat === undefined && (credentialsFirst || needsCredentials || (snapshot && prompts[snapshot.state])
    || (signedIn && !snapshot?.saved_selection && !vaultOpen))) setupLatch.current = true;
  const setup = setupLatch.current;
  const current = page ?? (needsCredentials ? (status?.problem ? 'credentials' : 'welcome') : null);

  useEffect(() => {
    if (current === 'credentials') void loadApiInfo().then(setApiInfo, () => setApiInfo(null));
  }, [current]);

  // Telegram refused the credentials at sign-in: back to their page.
  useEffect(() => {
    if (!lastAnswer || lastAnswer.ok || lastAnswer === handledRefusal.current || !lastAnswer.error?.includes('ApiCredentials')) return;
    handledRefusal.current = lastAnswer;
    if (setup) { setRefused(API_REFUSED); setPage('credentials'); }
  }, [lastAnswer, setup]);

  // Reopen the saved channel on its own; list channels when there is none.
  useEffect(() => {
    if (!signedIn || busy || vaultOpen) return;
    if (snapshot?.saved_selection && !autoOpened.current) {
      autoOpened.current = true;
      void live.send({ command: 'start' });
    } else if (chat === undefined && (pick || !snapshot?.saved_selection || (lastStart && !lastStart.ok)) && !listed.current) {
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
  const promptShown = !!snapshot && !!prompts[snapshot.state];
  const starting = !!status && !status.running && !status.problem;
  const signingIn = !!status?.running && !signedIn && !promptShown;
  const vaultPending = setup && !!vault && !readySource;
  const slow = useDelayed(connecting || starting || signingIn || vaultPending || (!!busy && busy !== 'list_channels'));
  const channelsSlow = useDelayed(signedIn && channels === null);
  /** The button of a page waiting for Telegram: plain at first, then a spinner and what is happening. */
  const waitButton = (label: string, text: string): StepButton => slow ? { label: text, busy: true } : { label, disabled: true };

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

  function submitAnswer(event: FormEvent) {
    event.preventDefault();
    if (!snapshot || busy) return;
    if (!answer.trim()) { setAnswerMissing(true); return; }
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
    if (!title.trim()) return;
    if (!confirmCreate) { setConfirmCreate(true); return; }
    setConfirmCreate(false);
    // A new archive counts as the pick while changing channel.
    pickArchive(0);
    void live.send({ command: 'create_archive', title: title.trim() });
  }

  function submitArchive(event: FormEvent) {
    if (choice === 'new') { createArchive(event); return; }
    event.preventDefault();
    choose(choice);
  }

  function showChannels() {
    setSetAside(lastStart);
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
  const offlineLink = setup ? null : <button className="link-button" onClick={offline}>Sfoglia i cataloghi senza connessione</button>;

  if (setup && current === 'welcome') return show(STEP.welcome, t('setup.welcome.title'), <Welcome />,
    { label: t('setup.next'), run: () => setPage('credentials') });

  if (setup && current === 'credentials') return show(STEP.credentials, 'Credenziali API di Telegram',
    <CredentialsPage info={apiInfo} refused={refused ?? (needsCredentials ? status?.problem ?? null : null)} saved={credentialsSaved} />,
    connecting ? waitButton('Avanti', 'Connessione…') : { label: 'Avanti', form: CREDENTIALS_FORM },
    { label: 'Indietro', run: () => setPage('welcome'), disabled: connecting });

  // The first poll arrives within milliseconds: nothing to show until then.
  if (!status) return <main className="catalog-launcher" />;

  // Telegram is starting: in the setup, the sign-in page without its field yet.
  if (setup && ((!status.running && !status.problem) || !snapshot)) return show(STEP.signIn, 'Accedi con Telegram',
    slow ? <Waiting text="Connessione a Telegram…" /> : null);

  if ((!status.running && !status.problem) || needsCredentials) return show(STEP.signIn, 'Avvio', <Waiting text="Avvio di GramVault…" />);

  if (!status.running) return show(STEP.signIn, 'Telegram non è partito',
    <><p role="alert">{status.problem}</p>{offlineLink}</>,
    { label: 'Riprova', run: live.start }, setup ? { label: 'Credenziali', run: () => setPage('credentials') } : undefined);

  if (!snapshot) return show(STEP.signIn, 'Connessione', <><Waiting text="Connessione a Telegram…" />{offlineLink}</>);

  const prompt = prompts[snapshot.state];
  if (prompt) return show(STEP.signIn, prompt.title, <>
    <p>{snapshot.state === 'Code' && snapshot.code_delivery ? `Telegram ti ha inviato un codice di accesso ${deliveries[snapshot.code_delivery] ?? ''}.`.replace(' .', '.') : prompt.intro}</p>
    {prompt.note && <p className="hint start-note">{prompt.note}</p>}
    <form id={ANSWER_FORM} className="telegram-form" onSubmit={submitAnswer}>
      {snapshot.state === 'Phone'
        ? <div className="phone-label"><span>{prompt.label}</span><PhoneField change={phoneChange} disabled={!!busy} /></div>
        : <label>{prompt.label}
          <input type={prompt.type} value={answer} autoComplete="off" spellCheck={false} maxLength={256}
            onChange={(event) => { setAnswer(event.target.value); setAnswerMissing(false); }} disabled={!!busy} autoFocus />
        </label>}
      <p className="hint">{prompt.hint}</p>
    </form>
    {answerMissing && <p role="alert" className="start-error">Compila il campo «{prompt.label}».</p>}
    {lastAnswer && !lastAnswer.ok && <p role="alert" className="start-error">{answerProblem(snapshot.state, lastAnswer.error)}</p>}
    {notice && <p role="alert">{notice}</p>}
    {lastStart?.error && <p role="alert">{lastStart.error}</p>}
    {/* Catalogs already on this PC stay readable without signing in. */}
    {offlineLink}
  </>, busy ? waitButton(prompt.submit, 'Verifica…') : { label: prompt.submit, form: ANSWER_FORM },
  setup && snapshot.state === 'Phone' ? { label: 'Indietro', run: () => setPage('credentials'), disabled: !!busy } : undefined);

  // Answer accepted, next state on its way: the setup keeps the last question.
  const asked = lastPrompt.current ? prompts[lastPrompt.current] : undefined;
  if (setup && !signedIn && asked && snapshot.state === 'Ready') return show(STEP.signIn, asked.title,
    <p>{asked.intro}</p>, waitButton(asked.submit, 'Accesso in corso…'));

  if (!signedIn) return show(STEP.signIn, 'Connessione', <>
    {snapshot.state === 'Closed' ? <p>La sessione Telegram è chiusa.</p>
      : prompts[snapshot.state] === undefined && !['Parameters', 'Ready'].includes(snapshot.state)
        ? <p>Telegram chiede un passaggio che GramVault non gestisce. Completalo da un’app Telegram ufficiale, poi riavvia GramVault.</p>
        : <Waiting text="Connessione a Telegram…" />}
    {offlineLink}
  </>);

  // An archive picked in the navigation pane: one loading card until it is
  // open, unless its result needs an answer (rebuild, empty channel, error).
  const awaitingPick = picked === null || lastStart === baseline;
  if (chat !== undefined && (awaitingPick || busy || vault || (lastStart?.ok && !adopt && !emptyChannel))) return <Card>
    <h1>Apertura dell’archivio</h1>
    <Waiting text="Apertura dell’archivio scelto…" />
  </Card>;

  if (setup && vault) return show(STEP.ready, 'Tutto pronto', <ReadyPage />,
    readySource ? { label: 'Apri GramVault', run: () => ready(readySource) } : waitButton('Apri GramVault', 'Apertura…'));

  // Re-reading the channel list keeps the list on screen instead of a wait card.
  const waiting = busy === 'list_channels' && channels !== null ? null : busy;
  if (!setup && (waiting || vault)) return show(STEP.archive, busy === 'create_archive' ? 'Creazione dell’archivio' : busy === 'initialize_channel' ? 'Preparazione del canale' : 'Apertura dell’archivio',
    <Waiting text={busy === 'start' ? 'Ricerca dell’archivio nel canale e apertura del catalogo…'
      : busy === 'create_archive' ? 'Creazione del canale privato e pubblicazione del messaggio che lo identifica…'
        : busy === 'initialize_channel' ? 'Pubblicazione del messaggio che identifica l’archivio…'
          : busy ? `${labels[busy] ?? busy}…` : 'Apertura di Esplora file…'} />);

  if (adopt) return show(STEP.archive, 'Ricostruire il catalogo?', <>
    <p>Su questo PC non c’è ancora il catalogo di questo archivio. GramVault può ricostruirlo leggendo il canale: non invia e non cancella nulla.</p>
    <p className="hint">Fallo solo se GramVault non è aperto su un altro PC con lo stesso archivio.</p>
  </>, busy === 'adopt_vault' ? waitButton('Ricostruisci', 'Ricostruzione in corso…')
    : { label: 'Ricostruisci', disabled: !adopt.genesis_hash || !!busy, run: () => void live.send({ command: 'adopt_vault', confirm_chat_id: adopt.chat_id, genesis_hash: adopt.genesis_hash }) },
  { label: 'Scegli un altro canale', run: showChannels, disabled: !!busy });

  if (emptyChannel) return show(STEP.archive, 'Il canale è vuoto', <>
    <p>Puoi usarlo come nuovo archivio. GramVault pubblica nel canale un piccolo messaggio che lo identifica come archivio; da lì in poi i messaggi del canale li gestisce l’app.</p>
    <p className="hint">Non scrivere a mano nel canale: un messaggio estraneo non rovina l’archivio, ma rende più difficile ricostruirlo.</p>
  </>, busy === 'initialize_channel' ? waitButton('Usa come archivio', 'Preparazione in corso…')
    : { label: 'Usa come archivio', disabled: !!busy, run: () => { pickArchive(emptyChannel.chat_id); void live.send({ command: 'initialize_channel', chat_id: emptyChannel.chat_id }); } },
  { label: 'Scegli un altro canale', run: showChannels, disabled: !!busy });

  const archiveError = lastStart && !lastStart.ok && <p role="alert">{lastStart.command === 'create_archive' ? 'Non sono riuscito a creare l’archivio' : lastStart.command === 'initialize_channel' ? 'Non sono riuscito a preparare il canale' : 'Non sono riuscito ad aprire il canale'}: {lastStart.error}</p>;
  const retrySaved = lastStart && !lastStart.ok && snapshot.saved_selection && <div className="actions"><button className="action" type="button" onClick={() => void live.send({ command: 'start' })}>Riprova con il canale salvato</button></div>;
  const createHint = confirmCreate
    ? <p className="hint">GramVault crea sul tuo account Telegram un canale privato chiamato «{title.trim()}» e ci pubblica un piccolo messaggio che lo identifica come archivio. Il canale resta tuo: puoi vederlo anche dall’app Telegram.</p>
    : <p className="hint">Un canale privato tutto nuovo, solo per i tuoi file.</p>;
  const channelList = channels === null ? <Waiting text="Caricamento dei canali…" />
    : channels.length === 0 ? <p>Nessun canale creato da questo account. Sono elencati solo i canali di cui sei il proprietario{notOwned ? ` (altri ${notOwned} esclusi)` : ''}.</p>
      : null;

  if (setup) return show(STEP.archive, 'Scegli l’archivio', <form id={ARCHIVE_FORM} className="telegram-form" onSubmit={submitArchive}>
    <p>Il canale privato dove GramVault terrà i tuoi file.</p>
    <label className="setup-choice">
      <input type="radio" name="archive" checked={choice === 'new'} onChange={() => setChoice('new')} />
      <span><strong>Crea un nuovo archivio</strong>Consigliato: un canale dedicato solo a GramVault.</span>
    </label>
    {choice === 'new' && <div className="setup-choice-detail">
      <label>Nome del canale
        <input value={title} maxLength={128} spellCheck={false} onChange={(event) => { setTitle(event.target.value); setConfirmCreate(false); }} />
      </label>
      {createHint}
    </div>}
    <label className="setup-choice">
      <input type="radio" name="archive" checked={choice !== 'new'} disabled={!channels?.length}
        onChange={() => { if (channels?.length) { setChoice(channels[0].chat_id); setConfirmCreate(false); } }} />
      <span><strong>Usa un canale che hai già{channelsSlow && <span className="setup-loading" role="status"><Loader2 aria-hidden="true" />caricamento dei canali…</span>}</strong>
        Apre un archivio esistente, o prepara un tuo canale vuoto.</span>
    </label>
    {choice !== 'new' && channels && <ul className="channel-list setup-choice-detail">{channels.map((channel) => <li key={channel.chat_id}>
      <button type="button" className="action" aria-pressed={choice === channel.chat_id} onClick={() => setChoice(channel.chat_id)}>{channel.title}</button>
    </li>)}</ul>}
    {channels?.length === 0 && channelList}
    {archiveError}
    {retrySaved}
    {notice && <p role="alert">{notice}</p>}
  </form>, busy === 'create_archive' ? waitButton('Avanti', 'Creazione in corso…')
    : busy === 'start' ? waitButton('Apri', 'Apertura in corso…')
      : { label: choice !== 'new' ? 'Apri' : confirmCreate ? 'Conferma e crea' : 'Avanti', form: ARCHIVE_FORM, disabled: choice === 'new' && !title.trim() },
  confirmCreate ? { label: 'Annulla', run: () => setConfirmCreate(false) } : undefined);

  return <Card>
    <h1>Il tuo archivio</h1>
    <form className="telegram-form" onSubmit={createArchive}>
      <label>Crea un nuovo archivio
        <input value={title} maxLength={128} spellCheck={false} onChange={(event) => { setTitle(event.target.value); setConfirmCreate(false); }} />
      </label>
      {createHint}
      <div className="actions">
        <button className="action primary" disabled={!title.trim()}>{confirmCreate ? 'Conferma e crea' : 'Crea archivio'}</button>
        {confirmCreate && <button type="button" className="action" onClick={() => setConfirmCreate(false)}>Annulla</button>}
      </div>
    </form>
    <h2 className="start-subtitle">Oppure usa un canale che hai già</h2>
    {archiveError}
    {retrySaved}
    {notice && <p role="alert">{notice}</p>}
    {channelList ?? <ul className="channel-list">{channels?.map((channel) => <li key={channel.chat_id}>
      <button className="action" aria-pressed={picked === channel.chat_id} onClick={() => choose(channel.chat_id)}>{channel.title}</button>
    </li>)}</ul>}
    {offlineLink}
  </Card>;
}
