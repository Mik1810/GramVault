import { invoke } from '@tauri-apps/api/core';
import { ArrowLeft, BookOpen, ChevronRight, Code, DatabaseBackup, Download, ExternalLink, FileText, HardDrive, Info, KeyRound, Languages, LogOut, Repeat, Scale, ShieldCheck, Trash2, Wrench } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { CheckReport, checkProblems } from './CheckReport';
import { loadApiInfo, type ApiInfo } from './Setup';
import { dateFormat, numberFormat, t, useI18n } from './i18n';
import { ErrorDetails, ErrorMessage, errorText, toUserError, type UserError } from './i18n/errors';
import { LanguagePicker } from './i18n/LanguagePicker';
import {
  autoCheckpoint, autoCheckpointCommand, CHECKPOINT_STEPS, commandLabel, connectionLabel, downloadDir, isLightRead, offline,
  purgeRemote, setAutoCheckpoint, setDownloadDir, setPurgeRemote, type AutoCheckpointSetting, type Live,
} from './live';

/** The app's language; the choice is kept between launches. */
function LanguageCard() {
  const { t } = useI18n();
  return <section className="settings-card language-card">
    <div>
      <h2><Languages aria-hidden="true" />{t('language.title')}</h2>
      <p className="hint">{t('language.hint')}</p>
    </div>
    <LanguagePicker />
  </section>;
}

/** The rows of the About card: web pages open in the browser, license files beside the app. */
const aboutRows = [
  { item: 'guide', Icon: BookOpen, title: 'Guida', text: 'Come usare GramVault, sul sito', web: true },
  { item: 'privacy', Icon: ShieldCheck, title: 'Privacy', text: 'Cosa resta sul PC e cosa va su Telegram', web: true },
  { item: 'source', Icon: Code, title: 'Codice sorgente', text: 'Il progetto su GitHub', web: true },
  { item: 'license', Icon: Scale, title: 'Licenza', text: 'Software libero, GNU AGPL v3.0 o successiva', web: false },
  { item: 'notices', Icon: FileText, title: 'Avvisi di terze parti', text: 'Licenze dei componenti inclusi', web: false },
];

/**
 * Version, the Telegram notice, the license, and links to the guide, the
 * privacy page and the source code. Every button opens a fixed address or
 * one of the two license files installed beside the app.
 */
function AboutCard() {
  const [version, setVersion] = useState<string | null>(null);
  const [problem, setProblem] = useState<UserError | null>(null);
  useEffect(() => { void invoke<string>('app_version').then(setVersion, () => setVersion(null)); }, []);
  const open = (item: string) => {
    setProblem(null);
    invoke('open_about', { item }).catch((reason: unknown) => setProblem(toUserError(reason)));
  };
  const preRelease = !!version && version.startsWith('0.');
  return <section className="settings-card">
    <h2><Info aria-hidden="true" />Informazioni</h2>
    <div className="about-version"><strong>GramVault {version ?? ''}</strong>{preRelease && <span className="about-tag">pre-release</span>}</div>
    <p className="hint">Usa l’API di Telegram. È un client non ufficiale, gratuito e open source, e non è affiliato a Telegram.</p>
    <ul className="about-rows">
      {aboutRows.map(({ item, Icon, title, text, web }) => <li key={item}>
        <button type="button" onClick={() => open(item)}>
          <Icon aria-hidden="true" className="about-icon" />
          <span className="about-text"><strong>{title}</strong><span>{text}</span></span>
          {web ? <ExternalLink aria-hidden="true" className="about-end" /> : <ChevronRight aria-hidden="true" className="about-end" />}
        </button>
      </li>)}
    </ul>
    <ErrorMessage error={problem} className="error" />
  </section>;
}

const when = dateFormat({ dateStyle: 'short', timeStyle: 'short' });
const count = numberFormat({ useGrouping: true });

type CheckpointStatus = { head_seq: number; last_seq: number | null; last_at: string | null; since: number };

/**
 * Automatic checkpoints: a switch, the frequency on a slider (shown only when
 * on), the newest checkpoint and a button to make one now.
 */
function CheckpointCard({ live, busy, open }: { live: Live; busy: string | null; open: boolean }) {
  const [setting, setSetting] = useState<AutoCheckpointSetting>(autoCheckpoint);
  const [drag, setDrag] = useState<number | null>(null);
  const send = live.send;
  const status = live.lastOk.checkpoint_status?.result as CheckpointStatus | undefined;
  const making = busy === 'create_checkpoint';
  const failed = live.results.find((item) => item.command === 'create_checkpoint' && !item.ok);

  // Read the status when the page opens, and again after a checkpoint.
  const latest = live.results.find((item) => ['create_checkpoint', 'auto_checkpoint_done'].includes(item.command));
  useEffect(() => {
    if (open) void send({ command: 'checkpoint_status' });
  }, [open, send, latest]);

  function change(next: AutoCheckpointSetting) {
    setSetting(next);
    setAutoCheckpoint(next);
    void send(autoCheckpointCommand(next));
  }

  const step = CHECKPOINT_STEPS.indexOf(setting.every as (typeof CHECKPOINT_STEPS)[number]);
  const position = drag ?? step;
  const last = CHECKPOINT_STEPS.length - 1;
  function select(index: number) {
    const every = CHECKPOINT_STEPS[Math.round(index)];
    setDrag(null);
    if (every !== setting.every) change({ ...setting, every });
  }
  return <section className="settings-card checkpoint-card">
    <div className="settings-switch-head">
      <h2 id="auto-checkpoint-title"><DatabaseBackup aria-hidden="true" />Checkpoint automatici</h2>
      <span className="settings-switch-state">{setting.on ? 'Attivato' : 'Disattivato'}</span>
      <button type="button" role="switch" className="switch" aria-checked={setting.on} aria-labelledby="auto-checkpoint-title"
        onClick={() => change({ ...setting, on: !setting.on })}><span /></button>
    </div>
    <p className="hint">Salva una copia del catalogo sul canale. Su un nuovo PC verranno scaricate solo le modifiche successive al checkpoint.</p>
    {setting.on && <div className="checkpoint-frequency">
      <label htmlFor="checkpoint-every">Frequenza</label>
      <span className="checkpoint-value">{count.format(CHECKPOINT_STEPS[Math.round(position)])} modifiche</span>
      <div className="checkpoint-slider">
        <div className="checkpoint-track" aria-hidden="true"><i style={{ width: `${position / last * 100}%` }} /></div>
        <input id="checkpoint-every" type="range" min={0} max={last} step={drag === null ? 1 : 'any'} value={position}
          aria-valuetext={`${count.format(CHECKPOINT_STEPS[Math.round(position)])} modifiche`}
          onPointerDown={event => {
            if (!event.isPrimary || event.button !== 0) return;
            event.currentTarget.setPointerCapture(event.pointerId);
            setDrag(step);
          }}
          onChange={event => drag === null ? select(event.target.valueAsNumber) : setDrag(event.target.valueAsNumber)}
          onPointerUp={event => { if (event.isPrimary && drag !== null) select(event.currentTarget.valueAsNumber); }}
          onLostPointerCapture={() => setDrag(null)}
          onPointerCancel={() => setDrag(null)} />
        <div className="checkpoint-ticks" aria-hidden="true">{CHECKPOINT_STEPS.map((value, i) =>
          <span key={value} className={i === Math.round(position) ? 'selected' : undefined}
            style={{ left: `${i / last * 100}%` }}>{count.format(value)}</span>)}</div>
      </div>
      <p className="hint">Il ripristino su un nuovo PC può richiedere qualche minuto.</p>
    </div>}
    <div className="settings-row">
      <span className={failed && !making ? 'error' : 'hint'}>
        {failed && !making ? `Checkpoint non riuscito: ${errorText(failed.error)}`
          : !status ? 'Lettura dell’ultimo checkpoint…'
            : status.last_seq === null ? `Nessun checkpoint ancora: un ripristino riscaricherebbe tutte le ${count.format(status.since)} modifiche.`
              : `Ultimo checkpoint: ${status.since === 0 ? 'aggiornato' : `${count.format(status.since)} ${status.since === 1 ? 'modifica' : 'modifiche'} fa`}${status.last_at ? `, il ${when.format(new Date(status.last_at))}` : ''}.`}
      </span>
      <button className="action" disabled={!open || (!!busy && !making && !isLightRead(busy))} onClick={() => void send({ command: 'create_checkpoint' })}>
        {making ? 'In corso…' : 'Crea ora'}
      </button>
    </div>
  </section>;
}

const bytes = numberFormat({ maximumFractionDigits: 1 });

function size(value: number) {
  if (value >= 1e9) return `${bytes.format(value / 1e9)} GB`;
  if (value >= 1e6) return `${bytes.format(value / 1e6)} MB`;
  return `${bytes.format(value / 1e3)} KB`;
}

/** Maintenance tools, each with one line on what it does. */
const tools: { command: string; extra?: Record<string, unknown>; title: string; text: string }[] = [
  { command: 'vault_status', title: 'Stato dell’archivio', text: 'File, copie verificate e operazioni in attesa. Non invia nulla.' },
  { command: 'drain_uploads', title: 'Completa gli invii', text: 'Termina subito le modifiche in attesa; di solito avviene da solo.' },
  { command: 'verify_restore', title: 'Verifica il ripristino', text: 'Ricostruisce il catalogo in prova e lo confronta. Non invia nulla.' },
  { command: 'reconcile', extra: { copy_checks: 20 }, title: 'Controlla il canale', text: 'Invii incerti, copie mancanti, permessi.' },
];

export function Advanced({ live, back, changeChannel, changeCredentials }: { live: Live; back: () => void; changeChannel: () => void; changeCredentials: () => void }) {
  const [confirmLogout, setConfirmLogout] = useState(false);
  const [confirmCredentials, setConfirmCredentials] = useState(false);
  const [api, setApi] = useState<ApiInfo | null>(null);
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
    void loadApiInfo().then(setApi, () => setApi(null));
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
      {/* The same indicator as the sidebar, following the connection. */}
      <div className="mode-indicator settings-state" data-connection={snapshot?.connection}><span />{connectionLabel(live)}</div>
    </header>

    <div className="settings-grid">
      <div className="settings-column">
        <section className="settings-card">
          <h2><Download aria-hidden="true" />Download</h2>
          <p className="hint">Dove salvare i file scaricati. Vuoto: la cartella Download di Windows{systemDir ? ` (${systemDir})` : ''}.</p>
          <form className="inline-form" onSubmit={(event) => { event.preventDefault(); if (!invalid) saveFolder(folder); }}>
            <input aria-label="Cartella dei download" value={folder} placeholder={systemDir ?? 'C:\\Users\\…\\Downloads'} spellCheck={false}
              onChange={(event) => { setFolder(event.target.value); setSaved(false); }} />
            <button type="button" className="action" onClick={() => void invoke<string | null>('pick_folder', { title: t('pickers.downloads') }).then((picked) => { if (picked) saveFolder(picked); }, () => undefined)}>Sfoglia…</button>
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

        <section className="settings-card">
          <div className="settings-switch-head">
            <h2 id="purge-remote-title"><Trash2 aria-hidden="true" />Eliminazione definitiva dal cestino</h2>
            <span className="settings-switch-state">{remote ? 'Attivato' : 'Disattivato'}</span>
            <button type="button" role="switch" className="switch" aria-checked={remote} aria-labelledby="purge-remote-title"
              onClick={() => { setPurgeRemote(!remote); setRemote(!remote); }}><span /></button>
          </div>
          <p className="hint">Libera spazio su Telegram: i file eliminati dal cestino vengono cancellati anche dal canale.</p>
        </section>

        <CheckpointCard live={live} busy={busy} open={open} />

        <section className="settings-card">
          <h2><Repeat aria-hidden="true" />Account e canale</h2>
          <div className="actions">
            <button className="action" disabled={!!busy} onClick={changeChannel}>Cambia canale</button>
            {confirmLogout
              ? <button className="action danger" onClick={() => { setConfirmLogout(false); void live.send({ command: 'logout' }); }}><LogOut aria-hidden="true" />Conferma uscita</button>
              : <button className="action" disabled={!!busy} onClick={() => setConfirmLogout(true)}><LogOut aria-hidden="true" />Esci da Telegram</button>}
          </div>
          <p className="hint">{confirmLogout ? 'L’uscita elimina la sessione da questo PC: al prossimo avvio servirà di nuovo il login.' : 'La sessione resta salvata su questo PC, protetta per il tuo utente Windows.'}</p>
          <div className="settings-row">
            <span className="hint">{api?.source === 'development' ? 'Credenziali API dal file di sviluppo.'
              : api?.apiId ? `Credenziali API: api_id ${api.apiId}, salvate su questo PC.` : 'Credenziali API salvate su questo PC.'}</span>
            {api?.source === 'saved' && (confirmCredentials
              ? <button className="action danger" disabled={!!busy} onClick={() => { setConfirmCredentials(false); changeCredentials(); }}><LogOut aria-hidden="true" />Esci e cambia</button>
              : <button className="action" disabled={!!busy} onClick={() => setConfirmCredentials(true)}><KeyRound aria-hidden="true" />Cambia credenziali API</button>)}
          </div>
          {confirmCredentials && <p className="hint">Per cambiare le credenziali serve uscire da Telegram: poi le inserisci e rifai l’accesso. Archivio e file non cambiano.</p>}
        </section>

        <LanguageCard />

        <AboutCard />
      </div>

      <section className="settings-card">
        <h2><Wrench aria-hidden="true" />Manutenzione</h2>
        <ul className="tool-list">{tools.map((tool) => {
          const running = busy === tool.command;
          // The outcome stays in the tool's own row: a floating notice would
          // cover the rows below it when the window is low.
          const outcome = !running && last?.command === tool.command ? last : null;
          return <li key={tool.command}>
            <div className="tool-row">
              <div><strong>{tool.title}</strong><p className="hint">{tool.text}</p></div>
              <button className="action" disabled={!!busy || !open} onClick={() => void live.send({ command: tool.command, ...tool.extra })}>{running ? 'In corso…' : 'Esegui'}</button>
            </div>
            {outcome && <div className={`tool-result${outcome.ok && !(tool.command === 'reconcile' && checkProblems(outcome.result).length) ? '' : ' failed'}`} role="status">
              <span>{!outcome.ok ? errorText(outcome.error)
                : tool.command !== 'reconcile' ? 'Completato.'
                  : checkProblems(outcome.result).length ? `Da sapere: ${checkProblems(outcome.result).join(' · ')}.` : 'Tutto in ordine.'}</span>
              {outcome.ok && outcome.result !== null && (tool.command === 'reconcile'
                ? <CheckReport result={outcome.result} />
                : <details><summary>Dettagli</summary><pre>{JSON.stringify(outcome.result, null, 2)}</pre></details>)}
              {!outcome.ok && <ErrorDetails error={outcome.error} />}
            </div>}
          </li>;
        })}</ul>
      </section>
    </div>

    {/* Other work (cache cleanup, logout) and notices stay a short toast. */}
    {(busy && busy !== 'offline' && busy !== 'create_checkpoint' && !isLightRead(busy) && !tools.some((tool) => tool.command === busy)) || live.notice ?<div className="toast" role="status" aria-live="polite">
      <span>{live.notice ?? `${commandLabel(busy!)} in corso…`}</span>
    </div> : null}
  </div>;
}
