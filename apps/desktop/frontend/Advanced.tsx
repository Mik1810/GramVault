import { invoke } from '@tauri-apps/api/core';
import { ArrowLeft, Download, HardDrive, LogOut, Repeat, Trash2, Wrench } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { downloadDir, labels, offline, purgeRemote, setDownloadDir, setPurgeRemote, type Live } from './live';

const bytes = new Intl.NumberFormat('it-IT', { maximumFractionDigits: 1 });

function size(value: number) {
  if (value >= 1e9) return `${bytes.format(value / 1e9)} GB`;
  if (value >= 1e6) return `${bytes.format(value / 1e6)} MB`;
  return `${bytes.format(value / 1e3)} KB`;
}

/** Maintenance tools, each with one line on what it does. */
const tools: { command: string; extra?: Record<string, unknown>; title: string; text: string }[] = [
  { command: 'vault_status', title: 'Stato dell’archivio', text: 'File, copie verificate e operazioni in attesa. Non invia nulla.' },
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
  const [remote, setRemote] = useState(purgeRemote);
  const snapshot = live.status?.snapshot ?? null;
  const busy = snapshot?.busy ?? (offline(live) ? 'offline' : null);
  const open = !!snapshot?.vault_open;
  const last = live.results.find((item) => tools.some((tool) => tool.command === item.command));

  useEffect(() => {
    void invoke<string | null>('default_download_dir').then(setSystemDir, () => setSystemDir(null));
  }, []);

  // Disk usage is read once when the page opens with the vault open.
  const asked = useRef(false);
  const send = live.send;
  useEffect(() => {
    if (open && !busy && !asked.current) {
      asked.current = true;
      void send({ command: 'cache_usage' });
    }
  }, [open, busy, send]);
  const usageResult = live.results.find((item) => item.ok && (item.command === 'cache_usage' || item.command === 'free_space'));
  const usage = usageResult?.result as { gramvault_bytes?: number; gramvault_limit?: number; tdlib_bytes?: number | null } | undefined;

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
            <button type="button" className="action" onClick={() => void invoke<string | null>('pick_folder', { title: 'Cartella dei download' }).then((picked) => { if (picked) saveFolder(picked); }, () => undefined)}>Sfoglia…</button>
            <button className="action primary" disabled={invalid}>Salva</button>
          </form>
          <div className="settings-row">
            <span className={invalid ? 'error' : 'hint'}>{invalid ? 'Serve un percorso completo, per esempio D:\\Scaricati.' : saved ? 'Salvato.' : custom ? 'Cartella personalizzata.' : 'Cartella predefinita.'}</span>
            {custom && <button className="link-button" onClick={() => saveFolder('')}>Usa la predefinita</button>}
          </div>
        </section>

        <section className="settings-card">
          <h2><HardDrive aria-hidden="true" />Spazio su disco</h2>
          <dl className="usage">
            <div><dt>Cache di GramVault</dt><dd>{usage ? `${size(usage.gramvault_bytes ?? 0)} su ${size(usage.gramvault_limit ?? 0)}` : '—'}</dd></div>
            <div><dt>Copie temporanee di Telegram</dt><dd>{usage ? (usage.tdlib_bytes == null ? 'n/d' : size(usage.tdlib_bytes)) : '—'}</dd></div>
          </dl>
          <div className="settings-row">
            <span className="hint">Le copie di Telegram si possono sempre cancellare: i file restano sul canale.</span>
            <button className="action" disabled={!!busy || !open} onClick={() => void live.send({ command: 'free_space' })}>Libera spazio</button>
          </div>
        </section>

        <section className="settings-card settings-switch-row">
          <Trash2 className="settings-switch-icon" aria-hidden="true" />
          <div className="settings-switch-text">
            <strong id="purge-remote-title">Eliminazione definitiva dal cestino</strong>
            <p className="hint">{remote
              ? 'Nel cestino ci sono «Elimina definitivamente» e «Svuota cestino»: cancellano i file anche dal canale Telegram e non si possono più recuperare.'
              : 'Il cestino conserva tutto e si può sempre ripristinare. Attiva per poter cancellare i file anche dal canale Telegram e liberare spazio.'}</p>
          </div>
          <span className="settings-switch-state">{remote ? 'Attivato' : 'Disattivato'}</span>
          <button type="button" role="switch" className="switch" aria-checked={remote} aria-labelledby="purge-remote-title"
            onClick={() => { setPurgeRemote(!remote); setRemote(!remote); }}><span /></button>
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
