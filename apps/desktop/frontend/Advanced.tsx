import { invoke } from '@tauri-apps/api/core';
import { ArrowLeft, Download, LogOut, Repeat, Wrench } from 'lucide-react';
import { useEffect, useState } from 'react';
import { downloadDir, labels, offline, setDownloadDir, type Live } from './live';

/** Maintenance tools, each with one line on what it does. */
const tools: { command: string; extra?: Record<string, unknown>; title: string; text: string }[] = [
  { command: 'vault_status', title: 'Stato del vault', text: 'File, copie verificate e operazioni in attesa. Non invia nulla.' },
  { command: 'drain_uploads', title: 'Completa gli invii', text: 'Termina subito le modifiche in attesa; di solito avviene da solo.' },
  { command: 'create_checkpoint', title: 'Crea un checkpoint', text: 'Istantanea del catalogo sul canale: ripristini futuri più rapidi.' },
  { command: 'verify_restore', title: 'Verifica il ripristino', text: 'Ricostruisce il catalogo in prova e lo confronta. Non invia nulla.' },
  { command: 'reconcile', extra: { copy_checks: 20 }, title: 'Controlla il canale', text: 'Invii incerti, copie mancanti, permessi.' },
];

export function Advanced({ live, back, changeChannel }: { live: Live; back: () => void; changeChannel: () => void }) {
  const [confirmLogout, setConfirmLogout] = useState(false);
  const [systemDir, setSystemDir] = useState<string | null>(null);
  const [folder, setFolder] = useState(() => downloadDir() ?? '');
  const [saved, setSaved] = useState(false);
  const snapshot = live.status?.snapshot ?? null;
  const busy = snapshot?.busy ?? (offline(live) ? 'offline' : null);
  const open = !!snapshot?.vault_open;
  const last = live.results.find((item) => tools.some((tool) => tool.command === item.command));

  useEffect(() => {
    void invoke<string | null>('default_download_dir').then(setSystemDir, () => setSystemDir(null));
  }, []);

  function saveFolder(path: string) {
    const value = path.trim();
    setDownloadDir(value || null);
    setFolder(value);
    setSaved(true);
    window.setTimeout(() => setSaved(false), 2500);
  }

  const custom = folder.trim();
  const invalid = custom !== '' && !/^([a-zA-Z]:\\|\\\\)/.test(custom);

  return <div className="settings">
    <header className="settings-header">
      <button className="icon-button" aria-label="Torna a Esplora file" onClick={back}><ArrowLeft aria-hidden="true" /></button>
      <h1>Impostazioni</h1>
      <span className="settings-state">{snapshot?.write_authorized ? 'Connesso a Telegram' : snapshot ? 'Connesso, scrittura non autorizzata' : 'Telegram non connesso'}</span>
    </header>

    <div className="settings-grid">
      <div className="settings-column">
        <section className="settings-card">
          <h2><Download aria-hidden="true" />Download</h2>
          <p className="hint">Dove salvare i file scaricati. Vuoto: la cartella Download di Windows{systemDir ? ` (${systemDir})` : ''}.</p>
          <form className="inline-form" onSubmit={(event) => { event.preventDefault(); if (!invalid) saveFolder(folder); }}>
            <input aria-label="Cartella dei download" value={folder} placeholder={systemDir ?? 'C:\\Users\\…\\Downloads'} spellCheck={false}
              onChange={(event) => { setFolder(event.target.value); setSaved(false); }} />
            <button className="action primary" disabled={invalid}>Salva</button>
          </form>
          <div className="settings-row">
            <span className={invalid ? 'error' : 'hint'}>{invalid ? 'Serve un percorso completo, per esempio D:\\Scaricati.' : saved ? 'Salvato.' : custom ? 'Cartella personalizzata.' : 'Cartella predefinita.'}</span>
            {custom && <button className="link-button" onClick={() => saveFolder('')}>Usa la predefinita</button>}
          </div>
        </section>

        <section className="settings-card">
          <h2><Repeat aria-hidden="true" />Account e canale</h2>
          <div className="actions">
            <button className="action" disabled={!!busy} onClick={changeChannel}>Cambia canale</button>
            {confirmLogout
              ? <button className="action danger" onClick={() => { setConfirmLogout(false); void live.send({ command: 'logout' }); }}><LogOut aria-hidden="true" />Conferma uscita</button>
              : <button className="action" disabled={!!busy} onClick={() => setConfirmLogout(true)}><LogOut aria-hidden="true" />Esci da Telegram</button>}
          </div>
          <p className="hint">{confirmLogout ? 'L’uscita elimina la sessione da questo PC: al prossimo avvio servirà di nuovo il login.' : 'La sessione resta salvata su questo PC, protetta per il tuo utente Windows.'}</p>
        </section>
      </div>

      <section className="settings-card">
        <h2><Wrench aria-hidden="true" />Manutenzione</h2>
        <ul className="tool-list">{tools.map((tool) => <li key={tool.command}>
          <div><strong>{tool.title}</strong><p className="hint">{tool.text}</p></div>
          <button className="action" disabled={!!busy || !open} onClick={() => void live.send({ command: tool.command, ...tool.extra })}>Esegui</button>
        </li>)}</ul>
      </section>
    </div>

    {(busy && busy !== 'offline') || live.notice || last ? <div className={`toast${last && !last.ok && !busy ? ' failed' : ''}`} role="status" aria-live="polite">
      <span>{busy && busy !== 'offline' ? `${labels[busy] ?? busy} in corso…` : live.notice ?? (last ? `${labels[last.command] ?? last.command}: ${last.ok ? 'completato' : last.error}` : '')}</span>
      {!busy && last?.ok && last.result !== null && <details><summary>Dettagli</summary><pre>{JSON.stringify(last.result, null, 2)}</pre></details>}
    </div> : null}
  </div>;
}
