import { invoke } from '@tauri-apps/api/core';
import { Check, Clock, ExternalLink, Info, KeyRound, Loader2, LockOpen } from 'lucide-react';
import { useEffect, useState, type FormEvent, type ReactNode } from 'react';

/** The sections of the first configuration, in order. */
export const SETUP_STEPS = ['Benvenuto', 'Credenziali API', 'Accesso', 'Archivio', 'Pronto'] as const;
export const STEP = { welcome: 0, credentials: 1, signIn: 2, archive: 3, ready: 4 } as const;

/**
 * A footer button: `form` submits that form, otherwise `run` is called.
 * `busy` shows a spinner in the button while the page waits for Telegram.
 */
export type StepButton = { label: string; run?: () => void; form?: string; disabled?: boolean; busy?: boolean };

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

/** Where the API credentials come from; the hash never reaches the window. */
export type ApiInfo = { source: 'development' | 'saved' | 'none'; apiId: number | null };

const MY_TELEGRAM = 'https://my.telegram.org';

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
 * The frame of the first configuration: sections with their titles on the
 * left, the current page on the right, Indietro and Avanti at the bottom.
 * The centre column grows with the window (a maximized window shows it
 * larger, not just surrounded by more empty space).
 */
export function SetupFrame({ step, title, children, back, next }: { step: number; title: string; children: ReactNode; back?: StepButton; next?: StepButton }) {
  const scale = useColumnScale();
  return <main className="setup" aria-labelledby="setup-title">
    <nav className="setup-steps" aria-label="Configurazione">
      <p className="section-label">GramVault</p>
      <ol>
        {SETUP_STEPS.map((name, index) => <li key={name} className={index === step ? 'current' : index < step ? 'done' : undefined}
          aria-current={index === step ? 'step' : undefined} title={name}>
          <span className="setup-number" aria-hidden="true">{index < step ? <Check /> : index + 1}</span><span className="setup-name">{name}</span>
        </li>)}
      </ol>
    </nav>
    <div className="setup-page">
      <div className="setup-column" style={scale > 1 ? { zoom: scale } : undefined}>
        <h1 id="setup-title">{title}</h1>
        {children}
        {/* Keyed by page: a click that changes page must never land on the
            next page's button (a submit) reused in place by React. */}
        <footer className="setup-footer" key={`${step}:${title}`}>
          {back ? <FooterButton button={back} /> : <span />}
          <span className="hint">Passo {step + 1} di {SETUP_STEPS.length}</span>
          {next ? <FooterButton button={next} primary /> : <span />}
        </footer>
      </div>
    </div>
  </main>;
}

function FooterButton({ button, primary = false }: { button: StepButton; primary?: boolean }) {
  return <button className={primary ? 'action primary' : 'action'} type={button.form && !button.busy ? 'submit' : 'button'} form={button.busy ? undefined : button.form}
    disabled={button.disabled || button.busy} onClick={button.busy ? undefined : button.run} aria-busy={button.busy || undefined}>
    {button.busy && <Loader2 aria-hidden="true" className="button-spinner" />}{button.label}
  </button>;
}

/** What to know before giving anything to GramVault (Telegram API terms §2.2). */
export function Welcome() {
  return <>
    <p>Un file explorer per i tuoi file, in un canale privato del tuo account Telegram. Prima di iniziare, tre cose da sapere.</p>
    <ul className="setup-notes">
      <li><Info aria-hidden="true" /><span>GramVault usa l’API di Telegram. È un client non ufficiale, gratuito e open source, e non è affiliato a Telegram.</span></li>
      <li><LockOpen aria-hidden="true" /><span>I file restano sui server di Telegram senza cifratura end-to-end: non usarlo per dati sensibili, e tieni una copia di ciò che conta.</span></li>
      <li><Clock aria-hidden="true" /><span>Telegram cancella gli account inattivi con tutti i loro dati, di default dopo 18 mesi. Il periodo si cambia nelle impostazioni di privacy di Telegram: è una regola di Telegram, non di GramVault.</span></li>
    </ul>
  </>;
}

export const CREDENTIALS_FORM = 'setup-credentials';

/**
 * api_id and api_hash of the user's own Telegram app. Saved ones are kept
 * when both fields are left empty; the hash is never shown again.
 */
export function CredentialsPage({ info, refused, saved }: { info: ApiInfo | null; refused: string | null; saved: () => void }) {
  const [apiId, setApiId] = useState('');
  const [apiHash, setApiHash] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const keep = info?.source !== 'none' && !apiId.trim() && !apiHash.trim();

  useEffect(() => { setProblem(null); }, [apiId, apiHash]);

  function openMyTelegram() {
    invoke('open_my_telegram').catch((reason: unknown) => setProblem(typeof reason === 'string' ? reason : `Apri ${MY_TELEGRAM} nel browser.`));
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    if (saving) return;
    if (keep && info) { saved(); return; }
    if (!/^\d+$/.test(apiId.trim()) || Number(apiId.trim()) <= 0) { setProblem('api_id è un numero: copialo da my.telegram.org.'); return; }
    if (!/^[0-9a-fA-F]{32}$/.test(apiHash.trim())) { setProblem('api_hash ha 32 caratteri, cifre e lettere da a a f.'); return; }
    setSaving(true);
    invoke('save_api_credentials', { apiId, apiHash }).then(() => { setApiHash(''); saved(); },
      (reason: unknown) => setProblem(typeof reason === 'string' ? reason : 'Impossibile salvare le credenziali.'))
      .finally(() => setSaving(false));
  }

  return <form id={CREDENTIALS_FORM} className="telegram-form" onSubmit={submit} noValidate>
    <p>Ogni utente usa le proprie credenziali, gratuite: Telegram le chiede a ogni app che usa la sua API. Si ottengono una volta sola.</p>
    <ol className="setup-howto">
      <li>Accedi a <button type="button" className="link-button inline-link" onClick={openMyTelegram}>my.telegram.org<ExternalLink aria-hidden="true" /></button> con il tuo numero di telefono. Il codice di conferma arriva nell’app Telegram.</li>
      <li>Apri «API development tools». La prima volta Telegram chiede di creare un’app: compila il modulo così, poi premi «Create application».
        <dl className="setup-form-guide">
          <dt>App title</dt><dd>Un nome a tua scelta, per esempio «Il mio archivio». Non usare la parola «Telegram».</dd>
          <dt>Short name</dt><dd>Da 5 a 32 lettere o cifre, senza spazi, per esempio «mioarchivio».</dd>
          <dt>URL</dt><dd>Lascialo vuoto.</dd>
          <dt>Platform</dt><dd>Desktop.</dd>
          <dt>Description</dt><dd>Facoltativa, per esempio «Archivio personale di file».</dd>
        </dl>
      </li>
      <li>Nella pagina che si apre copia qui sotto «App api_id» e «App api_hash».</li>
    </ol>
    <p className="hint">Se il sito risponde solo «ERROR», aspetta qualche minuto e riprova, anche da un altro browser: succede su my.telegram.org e non dipende da GramVault.</p>
    {info?.source === 'development' && <p className="hint">Questa build legge le credenziali da un file di sviluppo: si cambiano lì.</p>}
    {info?.source === 'saved' && <p className="hint"><KeyRound aria-hidden="true" className="inline-icon" />Credenziali salvate su questo PC: api_id {info.apiId ?? 'non leggibile'}. Lascia i campi vuoti per tenerle.</p>}
    {info?.source !== 'development' && <>
      <label>api_id
        <input value={apiId} inputMode="numeric" autoComplete="off" spellCheck={false} maxLength={12} placeholder="1234567"
          onChange={(event) => setApiId(event.target.value)} disabled={saving} autoFocus />
      </label>
      <label>api_hash
        <input type="password" value={apiHash} autoComplete="off" spellCheck={false} maxLength={64} placeholder="32 caratteri"
          onChange={(event) => setApiHash(event.target.value)} disabled={saving} />
      </label>
      <p className="hint">Restano solo su questo PC, protette da Windows per il tuo utente.</p>
    </>}
    {(problem ?? refused) && <p role="alert" className="start-error">{problem ?? refused}</p>}
  </form>;
}

/** Last page: the archive is open. */
export function ReadyPage() {
  return <>
    <p>L’archivio è collegato. Trascina file e cartelle nella finestra per caricarli, oppure usa Carica.</p>
    <ul className="setup-notes">
      <li><Check aria-hidden="true" /><span>Al prossimo avvio GramVault riapre da solo questo archivio.</span></li>
      <li><Info aria-hidden="true" /><span>Credenziali, uscita da Telegram e cambio di archivio sono nelle Impostazioni.</span></li>
    </ul>
  </>;
}

export function loadApiInfo(): Promise<ApiInfo> {
  return invoke<ApiInfo>('api_credentials');
}
