import { useState } from 'react';
import { labels, offline, type Finished, type Live } from './live';

/** Maintenance tools kept out of the everyday flow, each with one line on what it does. */
const tools: { command: string; extra?: Record<string, unknown>; title: string; text: string }[] = [
  { command: 'vault_status', title: 'Stato del vault', text: 'Mostra head, file, copie verificate e operazioni in attesa. Non invia nulla.' },
  { command: 'drain_uploads', title: 'Completa gli invii', text: 'Termina subito le modifiche rimaste in attesa. Di solito lo fa GramVault da solo.' },
  { command: 'create_checkpoint', title: 'Crea un checkpoint', text: 'Salva sul canale un’istantanea del catalogo: un ripristino futuro sarà più rapido.' },
  { command: 'verify_restore', title: 'Verifica il ripristino', text: 'Ricostruisce il catalogo in una cartella di prova e controlla che coincida. Non invia nulla.' },
  { command: 'reconcile', extra: { copy_checks: 20 }, title: 'Controlla il canale', text: 'Confronta catalogo e canale: invii incerti, copie mancanti, permessi.' },
];

function Result({ item }: { item: Finished }) {
  return <li className={item.ok ? 'result ok' : 'result failed'}>
    <strong>{labels[item.command] ?? item.command}: {item.ok ? 'completato' : 'non riuscito'}</strong>
    {item.error && <p role="alert">{item.error}</p>}
    {item.ok && item.result !== null && <details><summary>Dettagli</summary><pre>{JSON.stringify(item.result, null, 2)}</pre></details>}
  </li>;
}

export function Advanced({ live, back, changeChannel }: { live: Live; back: () => void; changeChannel: () => void }) {
  const [confirmLogout, setConfirmLogout] = useState(false);
  const snapshot = live.status?.snapshot ?? null;
  const busy = snapshot?.busy ?? (offline(live) ? 'offline' : null);
  const open = !!snapshot?.vault_open;
  const shown = live.results.filter((item) => tools.some((tool) => tool.command === item.command));
  return <main className="catalog-launcher"><section className="catalog-card telegram-card">
    <p className="section-label">GramVault</p>
    <h1>Impostazioni avanzate</h1>
    <p>{snapshot?.write_authorized ? 'Connesso a Telegram, scrittura sul canale autorizzata.' : snapshot ? 'Connesso a Telegram.' : 'Telegram non è connesso.'}</p>
    {busy && busy !== 'offline' && <p role="status">In corso: {labels[busy] ?? busy}…</p>}

    <ul className="tool-list">{tools.map((tool) => <li key={tool.command}>
      <div><strong>{tool.title}</strong><p className="hint">{tool.text}</p></div>
      <button className="action" disabled={!!busy || !open} onClick={() => void live.send({ command: tool.command, ...tool.extra })}>Esegui</button>
    </li>)}</ul>

    <h2>Account e canale</h2>
    <div className="actions">
      <button className="action" disabled={!!busy} onClick={changeChannel}>Cambia canale</button>
      {confirmLogout
        ? <button className="action danger" onClick={() => { setConfirmLogout(false); void live.send({ command: 'logout' }); }}>Conferma: esci ed elimina la sessione da questo PC</button>
        : <button className="action" disabled={!!busy} onClick={() => setConfirmLogout(true)}>Esci da Telegram</button>}
    </div>

    {live.notice && <p role="alert">{live.notice}</p>}
    {shown.length > 0 && <ul className="results">{shown.map((item, index) => <Result key={`${item.id}-${index}`} item={item} />)}</ul>}
    <div className="actions"><button className="action primary" onClick={back}>Torna a Esplora file</button></div>
  </section></main>;
}
