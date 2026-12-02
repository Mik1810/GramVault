import { invoke } from '@tauri-apps/api/core';
import { Loader2 } from 'lucide-react';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import type { Source } from './CatalogExplorer';
import { PhoneField } from './PhoneField';
import { labels, type Finished, type Live } from './live';

/** One step of the sign-in: a title, why it is asked, the field and a hint. */
const prompts: Record<string, { title: string; intro: string; note?: string; label: string; type: string; hint: string; submit: string }> = {
  Phone: {
    title: 'Accedi con Telegram',
    intro: 'I tuoi file, in un canale privato del tuo account Telegram.',
    note: 'Accedi una volta: la sessione resta su questo PC.',
    label: 'Numero di telefono', type: 'tel', hint: 'Telegram ti invierà un codice per confermare l’accesso.', submit: 'Continua',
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
    label: 'Indirizzo email', type: 'email', hint: 'Riceverai lì un codice di conferma.', submit: 'Continua',
  },
  EmailCode: {
    title: 'Codice via email',
    intro: 'Telegram ti ha inviato un codice per email.',
    label: 'Codice', type: 'text', hint: 'Controlla anche la cartella dello spam.', submit: 'Accedi',
  },
};
/**
 * A refused answer, in the user's words. TDLib's description is redacted on
 * purpose (it may echo the input), so the step and the error code decide.
 */
function answerProblem(state: string, error: string | null): string {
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

function Card({ children }: { children: React.ReactNode }) {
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
 */
export function Start({ live, ready, offline, pick = false, chat }: { live: Live; ready: (source: Source) => void; offline: () => void; pick?: boolean; chat?: number }) {
  const { status, results, notice } = live;
  // A stopped session (after logout, say) leaves its last state behind: ignore it.
  const snapshot = status?.running ? status.snapshot ?? null : null;
  const [answer, setAnswer] = useState('');
  const [picked, setPicked] = useState<number | null>(null);
  // The last archive result seen when the user picked: only a newer one
  // tells that the archive picked is the one now open.
  const [baseline, setBaseline] = useState<Finished | undefined>(undefined);
  const [title, setTitle] = useState('GramVault');
  const [confirmCreate, setConfirmCreate] = useState(false);
  const started = useRef(false);
  // Changing channel: never reopen the saved one on its own.
  const autoOpened = useRef(pick);
  const listed = useRef(false);

  // Start the Telegram session once when the window opens.
  useEffect(() => {
    if (!started.current && status && !status.running && !status.problem) {
      started.current = true;
      live.start();
    }
  }, [status, live]);

  const signedIn = snapshot?.state === 'Ready' && snapshot.account_verified;
  const busy = snapshot?.busy ?? null;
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

  // While changing channel the archive still open does not count: only the
  // successful result of the pick does.
  const vaultOpen = !!snapshot?.vault_open && (!pick || (picked !== null && !!lastStart?.ok && lastStart !== baseline && !busy));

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
    if (!snapshot) return;
    void live.send({ command: 'answer', generation: snapshot.generation, value: answer }).then((queued) => { if (queued) setAnswer(''); });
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

  function showChannels() {
    setSetAside(lastStart);
    listed.current = true;
    void live.send({ command: 'list_channels', offset: 0, limit: 200 });
  }

  const offlineLink = <button className="link-button" onClick={offline}>Sfoglia i cataloghi senza connessione</button>;

  if (!status || (!status.running && !status.problem)) return <Card><h1>Avvio</h1><Waiting text="Avvio di GramVault…" /></Card>;

  if (!status.running) return <Card>
    <h1>Telegram non è partito</h1>
    <p role="alert">{status.problem}</p>
    <div className="actions"><button className="action primary" onClick={live.start}>Riprova</button></div>
    {offlineLink}
  </Card>;

  if (!snapshot) return <Card><h1>Connessione</h1><Waiting text="Connessione a Telegram…" />{offlineLink}</Card>;

  const prompt = prompts[snapshot.state];
  if (prompt) return <Card>
    <h1>{prompt.title}</h1>
    <p>{snapshot.state === 'Code' && snapshot.code_delivery ? `Telegram ti ha inviato un codice di accesso ${deliveries[snapshot.code_delivery] ?? ''}.`.replace(' .', '.') : prompt.intro}</p>
    {prompt.note && <p className="hint start-note">{prompt.note}</p>}
    <form className="telegram-form" onSubmit={submitAnswer}>
      {snapshot.state === 'Phone'
        ? <div className="phone-label"><span>{prompt.label}</span><PhoneField change={setAnswer} disabled={!!busy} /></div>
        : <label>{prompt.label}
          <input type={prompt.type} value={answer} autoComplete="off" spellCheck={false} maxLength={256}
            onChange={(event) => setAnswer(event.target.value)} disabled={!!busy} autoFocus />
        </label>}
      <p className="hint">{prompt.hint}</p>
      <div className="actions"><button className="action primary" disabled={!!busy || !answer.trim()}>{prompt.submit}</button></div>
    </form>
    {lastAnswer && !lastAnswer.ok && <p role="alert" className="start-error">{answerProblem(snapshot.state, lastAnswer.error)}</p>}
    {notice && <p role="alert">{notice}</p>}
    {lastStart?.error && <p role="alert">{lastStart.error}</p>}
    {/* Catalogs already on this PC stay readable without signing in. */}
    {offlineLink}
  </Card>;

  if (!signedIn) return <Card>
    <h1>Connessione</h1>
    {snapshot.state === 'Closed' ? <p>La sessione Telegram è chiusa.</p>
      : prompts[snapshot.state] === undefined && !['Parameters', 'Ready'].includes(snapshot.state)
        ? <p>Telegram chiede un passaggio che GramVault non gestisce. Completalo da un’app Telegram ufficiale, poi riavvia GramVault.</p>
        : <Waiting text="Connessione a Telegram…" />}
    {offlineLink}
  </Card>;

  // An archive picked in the navigation pane: one loading card until it is
  // open, unless its result needs an answer (rebuild, empty channel, error).
  const awaitingPick = picked === null || lastStart === baseline;
  if (chat !== undefined && (awaitingPick || busy || vault || (lastStart?.ok && !adopt && !emptyChannel))) return <Card>
    <h1>Apertura dell’archivio</h1>
    <Waiting text="Apertura dell’archivio scelto…" />
  </Card>;

  // Re-reading the channel list keeps the list on screen instead of a wait card.
  const waiting = busy === 'list_channels' && channels !== null ? null : busy;
  if (waiting || vault) return <Card>
    <h1>{busy === 'create_archive' ? 'Creazione dell’archivio' : busy === 'initialize_channel' ? 'Preparazione del canale' : 'Apertura dell’archivio'}</h1>
    <Waiting text={busy === 'start' ? 'Ricerca dell’archivio nel canale e apertura del catalogo…'
      : busy === 'create_archive' ? 'Creazione del canale privato e pubblicazione del messaggio che lo identifica…'
        : busy === 'initialize_channel' ? 'Pubblicazione del messaggio che identifica l’archivio…'
          : busy ? `${labels[busy] ?? busy}…` : 'Apertura di Esplora file…'} />
  </Card>;

  if (adopt) return <Card>
    <h1>Ricostruire il catalogo?</h1>
    <p>Su questo PC non c’è ancora il catalogo di questo archivio. GramVault può ricostruirlo leggendo il canale: non invia e non cancella nulla.</p>
    <p className="hint">Fallo solo se GramVault non è aperto su un altro PC con lo stesso archivio.</p>
    <div className="actions">
      <button className="action primary" disabled={!adopt.genesis_hash}
        onClick={() => void live.send({ command: 'adopt_vault', confirm_chat_id: adopt.chat_id, genesis_hash: adopt.genesis_hash })}>Ricostruisci</button>
      <button className="action" onClick={showChannels}>Scegli un altro canale</button>
    </div>
  </Card>;

  if (emptyChannel) return <Card>
    <h1>Il canale è vuoto</h1>
    <p>Puoi usarlo come nuovo archivio. GramVault pubblica nel canale un piccolo messaggio che lo identifica come archivio; da lì in poi i messaggi del canale li gestisce l’app.</p>
    <p className="hint">Non scrivere a mano nel canale: un messaggio estraneo non rovina l’archivio, ma rende più difficile ricostruirlo.</p>
    <div className="actions">
      <button className="action primary" onClick={() => { pickArchive(emptyChannel.chat_id); void live.send({ command: 'initialize_channel', chat_id: emptyChannel.chat_id }); }}>Usa come archivio</button>
      <button className="action" onClick={showChannels}>Scegli un altro canale</button>
    </div>
  </Card>;

  return <Card>
    <h1>Il tuo archivio</h1>
    <form className="telegram-form" onSubmit={createArchive}>
      <label>Crea un nuovo archivio
        <input value={title} maxLength={128} spellCheck={false} onChange={(event) => { setTitle(event.target.value); setConfirmCreate(false); }} />
      </label>
      {confirmCreate
        ? <p className="hint">GramVault crea sul tuo account Telegram un canale privato chiamato «{title.trim()}» e ci pubblica un piccolo messaggio che lo identifica come archivio. Il canale resta tuo: puoi vederlo anche dall’app Telegram.</p>
        : <p className="hint">Un canale privato tutto nuovo, solo per i tuoi file.</p>}
      <div className="actions">
        <button className="action primary" disabled={!title.trim()}>{confirmCreate ? 'Conferma e crea' : 'Crea archivio'}</button>
        {confirmCreate && <button type="button" className="action" onClick={() => setConfirmCreate(false)}>Annulla</button>}
      </div>
    </form>
    <h2 className="start-subtitle">Oppure usa un canale che hai già</h2>
    {lastStart && !lastStart.ok && <p role="alert">{lastStart.command === 'create_archive' ? 'Non sono riuscito a creare l’archivio' : lastStart.command === 'initialize_channel' ? 'Non sono riuscito a preparare il canale' : 'Non sono riuscito ad aprire il canale'}: {lastStart.error}</p>}
    {lastStart && !lastStart.ok && snapshot.saved_selection && <div className="actions"><button className="action primary" onClick={() => void live.send({ command: 'start' })}>Riprova con il canale salvato</button></div>}
    {notice && <p role="alert">{notice}</p>}
    {channels === null ? <Waiting text="Caricamento dei canali…" />
      : channels.length === 0 ? <p>Nessun canale creato da questo account. Sono elencati solo i canali di cui sei il proprietario{notOwned ? ` (altri ${notOwned} esclusi)` : ''}.</p>
        : <ul className="channel-list">{channels.map((channel) => <li key={channel.chat_id}>
          <button className="action" aria-pressed={picked === channel.chat_id} onClick={() => choose(channel.chat_id)}>{channel.title}</button>
        </li>)}</ul>}
    {offlineLink}
  </Card>;
}
