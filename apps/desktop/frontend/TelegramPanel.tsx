import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState, type FormEvent } from 'react';

type Channel = { chat_id: number; vault_id: string };
type Snapshot = {
  state: string; generation: number; code_delivery: string | null; account_verified: boolean;
  selection: Channel | null; saved_selection: Channel | null; write_authorized: boolean;
  vault_open: boolean; busy: string | null;
};
type Status = { running: boolean; snapshot: Snapshot | null; problem: string | null; newProfile: boolean };
type Finished = { id: number; command: string; ok: boolean; result: unknown; error: string | null };
type LiveView = { status: Status; finished: Finished[]; catalogGeneration: number };
type Reply = { accepted: number | null; busy: boolean; closed: boolean };
type Command = { command: string; [field: string]: unknown };

const labels: Record<string, string> = {
  answer: 'Accesso', list_channels: 'Elenco canali', select_channel: 'Scelta canale', open_vault: 'Apertura vault',
  adopt_vault: 'Presa in carico', vault_status: 'Stato del vault', drain_uploads: 'Completamento upload',
  import_folder: 'Import', export_vault: 'Export', create_checkpoint: 'Checkpoint', verify_restore: 'Verifica restore',
  reconcile: 'Riconciliazione', close: 'Chiusura', logout: 'Uscita',
};

const prompts: Record<string, { label: string; type: string; hint: string }> = {
  Phone: { label: 'Numero di telefono', type: 'tel', hint: 'Formato internazionale, per esempio +39…, senza spazi.' },
  Code: { label: 'Codice di accesso', type: 'text', hint: 'Il codice che Telegram ti ha appena inviato.' },
  Password: { label: 'Password della verifica in due passaggi', type: 'password', hint: 'La password cloud di Telegram, se l’hai impostata.' },
  EmailAddress: { label: 'Indirizzo email', type: 'email', hint: 'Telegram chiede un’email di accesso.' },
  EmailCode: { label: 'Codice ricevuto per email', type: 'text', hint: 'Il codice inviato all’indirizzo indicato.' },
};

const deliveries: Record<string, string> = {
  Telegram: 'nell’app Telegram su un altro dispositivo', Sms: 'via SMS', Call: 'con una chiamata',
  FlashCall: 'con una chiamata breve', MissedCall: 'con una chiamata persa', Fragment: 'tramite Fragment',
};

function message(reason: unknown, fallback: string) {
  return typeof reason === 'string' ? reason : fallback;
}

function Result({ item }: { item: Finished }) {
  const title = labels[item.command] ?? item.command;
  return <li className={item.ok ? 'result ok' : 'result failed'}>
    <strong>{title}: {item.ok ? 'completato' : 'non riuscito'}</strong>
    {item.error && <p role="alert">{item.error}</p>}
    {item.ok && item.result !== null && item.command !== 'list_channels' && <pre>{JSON.stringify(item.result, null, 2)}</pre>}
  </li>;
}

export function TelegramPanel({ back, catalogChanged }: { back: () => void; catalogChanged: () => void }) {
  const [status, setStatus] = useState<Status | null>(null);
  const [results, setResults] = useState<Finished[]>([]);
  const [channels, setChannels] = useState<{ chat_id: number; title: string }[] | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [answer, setAnswer] = useState('');
  const [vaultId, setVaultId] = useState('');
  const [genesis, setGenesis] = useState('');
  const [source, setSource] = useState('');
  const [destination, setDestination] = useState('');
  const [confirmLogout, setConfirmLogout] = useState(false);
  const generation = useRef<number | null>(null);

  function absorb(view: LiveView) {
    setStatus(view.status);
    if (view.finished.length > 0) {
      setResults((previous) => [...view.finished.slice().reverse(), ...previous].slice(0, 12));
      for (const item of view.finished) {
        if (item.ok && item.command === 'list_channels') {
          setChannels((item.result as { channels: { chat_id: number; title: string }[] }).channels);
        }
      }
    }
    if (generation.current !== null && view.catalogGeneration !== generation.current) catalogChanged();
    generation.current = view.catalogGeneration;
  }

  useEffect(() => {
    let active = true;
    const poll = () => void invoke<LiveView>('live_poll').then((view) => { if (active) absorb(view); }, () => undefined);
    poll();
    const timer = window.setInterval(poll, 500);
    return () => { active = false; window.clearInterval(timer); };
  }, []);

  const snapshot = status?.snapshot ?? null;
  useEffect(() => {
    const chosen = snapshot?.selection ?? snapshot?.saved_selection;
    if (chosen && !vaultId) setVaultId(chosen.vault_id);
  }, [snapshot, vaultId]);

  function start() {
    setNotice(null);
    void invoke<LiveView>('live_start').then(absorb, (reason: unknown) => setNotice(message(reason, 'Avvio non riuscito.')));
  }

  function send(command: Command, after?: () => void) {
    setNotice(null);
    void invoke<Reply>('live_submit', { command }).then((reply) => {
      if (reply.busy) setNotice('GramVault sta ancora lavorando: riprova tra poco.');
      else if (reply.closed) setNotice('La sessione Telegram non è attiva.');
      else after?.();
    }, (reason: unknown) => setNotice(message(reason, 'Richiesta non valida.')));
  }

  function submitAnswer(event: FormEvent) {
    event.preventDefault();
    if (!snapshot) return;
    send({ command: 'answer', generation: snapshot.generation, value: answer }, () => setAnswer(''));
  }

  const running = status?.running ?? false;
  const busy = snapshot?.busy ?? null;
  const prompt = snapshot ? prompts[snapshot.state] : undefined;
  const ready = snapshot?.state === 'Ready' && snapshot.account_verified;
  const selection = snapshot?.selection ?? null;

  return <main className="catalog-launcher"><section className="catalog-card telegram-card">
    <p className="section-label">GramVault · Telegram</p>
    <h1>Sessione e vault</h1>

    {!running ? <>
      {status?.problem && <p role="alert">{status.problem}</p>}
      <p>La sessione resta salvata su questo PC, protetta per il tuo utente Windows. Le prossime volte non serve rifare l’accesso.</p>
      <div className="actions"><button className="action primary" onClick={start}>{status?.problem ? 'Riprova' : 'Connetti a Telegram'}</button></div>
    </> : !snapshot ? <p role="status">Avvio di Telegram…</p> : <>
      <p role="status" aria-live="polite">
        {busy ? `In corso: ${labels[busy] ?? busy}…` : ready ? (snapshot.write_authorized ? 'Connesso · scrittura autorizzata' : 'Connesso') : `Stato: ${snapshot.state}`}
      </p>

      {prompt && <form className="telegram-form" onSubmit={submitAnswer}>
        <label>{prompt.label}
          <input type={prompt.type} value={answer} autoComplete="off" spellCheck={false} maxLength={256}
            onChange={(event) => setAnswer(event.target.value)} disabled={!!busy} autoFocus />
        </label>
        <p className="hint">{snapshot.state === 'Code' && snapshot.code_delivery ? `Codice inviato ${deliveries[snapshot.code_delivery] ?? snapshot.code_delivery}.` : prompt.hint}</p>
        <div className="actions"><button className="action primary" disabled={!!busy || !answer.trim()}>Invia</button></div>
      </form>}

      {!prompt && !ready && snapshot.state !== 'Closed' && <p>Telegram chiede un passaggio che GramVault non gestisce ({snapshot.state}). Completalo da un’app Telegram ufficiale.</p>}

      {ready && <>
        <h2>Canale</h2>
        {selection ? <p>Canale selezionato · vault {selection.vault_id.slice(0, 8)}</p> : <p>Scegli il canale privato che contiene il vault.</p>}
        <div className="actions">
          {snapshot.saved_selection && !selection && <button className="action primary" disabled={!!busy}
            onClick={() => send({ command: 'select_channel', chat_id: snapshot.saved_selection!.chat_id, vault_id: snapshot.saved_selection!.vault_id })}>Usa il canale salvato</button>}
          <button className="action" disabled={!!busy} onClick={() => send({ command: 'list_channels', offset: 0, limit: 200 })}>Elenca i canali</button>
        </div>
        {channels && <>
          <label>Identificativo del vault
            <input value={vaultId} onChange={(event) => setVaultId(event.target.value.trim())} spellCheck={false} placeholder="UUID del vault" />
          </label>
          <ul className="channel-list">{channels.map((channel) => <li key={channel.chat_id}>
            <button className="action" disabled={!!busy || !vaultId} onClick={() => send({ command: 'select_channel', chat_id: channel.chat_id, vault_id: vaultId })}>{channel.title}</button>
          </li>)}</ul>
        </>}

        {selection && <>
          <h2>Vault</h2>
          {!snapshot.vault_open ? <>
            <div className="actions"><button className="action primary" disabled={!!busy} onClick={() => send({ command: 'open_vault' })}>Apri il vault</button></div>
            <details>
              <summary>Prendi in carico il vault su questo PC</summary>
              <p>Ricostruisce il catalogo dal canale. Usalo solo se su questo PC non c’è ancora il catalogo e l’altra installazione è chiusa.</p>
              <label>Hash di genesi del bootstrap
                <input value={genesis} onChange={(event) => setGenesis(event.target.value.trim())} spellCheck={false} />
              </label>
              <div className="actions"><button className="action" disabled={!!busy || !genesis}
                onClick={() => send({ command: 'adopt_vault', confirm_chat_id: selection.chat_id, genesis_hash: genesis })}>Prendi in carico</button></div>
            </details>
          </> : <>
            <div className="actions">
              <button className="action primary" onClick={back}>Apri Esplora file</button>
              <button className="action" disabled={!!busy} onClick={() => send({ command: 'vault_status' })}>Stato</button>
              <button className="action" disabled={!!busy} onClick={() => send({ command: 'drain_uploads' })}>Completa gli upload</button>
              <button className="action" disabled={!!busy} onClick={() => send({ command: 'create_checkpoint' })}>Crea checkpoint</button>
              <button className="action" disabled={!!busy} onClick={() => send({ command: 'verify_restore' })}>Verifica il restore</button>
              <button className="action" disabled={!!busy} onClick={() => send({ command: 'reconcile', copy_checks: 20 })}>Riconcilia</button>
            </div>
            <form className="telegram-form" onSubmit={(event) => { event.preventDefault(); send({ command: 'import_folder', source }, () => setSource('')); }}>
              <label>Cartella da importare (percorso completo)
                <input value={source} onChange={(event) => setSource(event.target.value)} spellCheck={false} placeholder="C:\Users\…\Documenti" />
              </label>
              <div className="actions"><button className="action" disabled={!!busy || !source.trim()}>Importa</button></div>
            </form>
            <form className="telegram-form" onSubmit={(event) => { event.preventDefault(); send({ command: 'export_vault', destination }); }}>
              <label>Cartella in cui esportare (percorso completo)
                <input value={destination} onChange={(event) => setDestination(event.target.value)} spellCheck={false} placeholder="D:\Backup" />
              </label>
              <div className="actions"><button className="action" disabled={!!busy || !destination.trim()}>Esporta</button></div>
            </form>
          </>}
        </>}
      </>}

      <div className="actions session-actions">
        <button className="action" disabled={!!busy} onClick={() => send({ command: 'close' })}>Chiudi la sessione</button>
        {confirmLogout
          ? <button className="action danger" onClick={() => { setConfirmLogout(false); send({ command: 'logout' }); }}>Conferma: esci ed elimina la chiave</button>
          : <button className="action" disabled={!!busy} onClick={() => setConfirmLogout(true)}>Esci da Telegram</button>}
      </div>
    </>}

    {notice && <p role="alert">{notice}</p>}
    {results.length > 0 && <ul className="results">{results.map((item) => <Result key={item.id} item={item} />)}</ul>}
    <div className="actions"><button className="action" onClick={back}>Torna agli archivi</button></div>
  </section></main>;
}
