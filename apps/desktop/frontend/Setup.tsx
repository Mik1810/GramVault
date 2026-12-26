import { invoke } from '@tauri-apps/api/core';
import { Check, Clock, ExternalLink, Info, KeyRound, Languages, Loader2, LockOpen } from 'lucide-react';
import { useEffect, useState, type FormEvent, type ReactNode } from 'react';
import { rich, useI18n } from './i18n';
import { errorText, toUserError } from './i18n/errors';
import type { Live } from './live';
import { PasswordField } from './PasswordField';
import { isWindows } from './platform';
import { useFromStore } from './storeInstall';
import { LanguagePicker } from './i18n/LanguagePicker';

/** The sections of the first configuration, in order (their names are in the dictionary). */
export const SETUP_STEPS = ['welcome', 'credentials', 'signIn', 'archive', 'ready'] as const;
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

/**
 * On Linux the start reads the credentials from the system keyring, which may
 * be waiting for its password: true to say so instead of a bare wait.
 */
export function useKeyringWait(live: Live): boolean {
  return useDelayed(live.startPending) && !isWindows;
}

/** Where the API credentials come from; the hash never reaches the window. */
export type ApiInfo = { source: 'development' | 'saved' | 'none'; apiId: number | null };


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
  const { t } = useI18n();
  return <main className="setup" aria-labelledby="setup-title">
    <nav className="setup-steps" aria-label={t('setup.navigation')}>
      <p className="section-label">GramVault</p>
      <ol>
        {SETUP_STEPS.map((id, index) => {
          const name = t(`setup.steps.${id}`);
          return <li key={id} className={index === step ? 'current' : index < step ? 'done' : undefined}
            aria-current={index === step ? 'step' : undefined} title={name}>
            <span className="setup-number" aria-hidden="true">{index < step ? <Check /> : index + 1}</span><span className="setup-name">{name}</span>
          </li>;
        })}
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
          <span className="hint">{t('setup.stepOf', { step: step + 1, total: SETUP_STEPS.length })}</span>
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
export function Welcome({ demo }: { demo?: () => void }) {
  const { t } = useI18n();
  // The Microsoft Store version only (#70): the demo archive, so that GramVault
  // can be seen without a Telegram account, by Store certification too.
  const store = useFromStore();
  return <>
    <div className="setup-language"><Languages aria-hidden="true" /><span>{t('language.label')}</span><LanguagePicker /></div>
    <p>{t('setup.welcome.intro')}</p>
    <ul className="setup-notes">
      <li><Info aria-hidden="true" /><span>{t('setup.welcome.telegram')}</span></li>
      {/* To rewrite when client-side encryption arrives (planned after v1). */}
      <li><LockOpen aria-hidden="true" /><span>{t('setup.welcome.encryption')}</span></li>
      <li><Clock aria-hidden="true" /><span>{t('setup.welcome.inactive')}</span></li>
    </ul>
    {demo && store && <p className="hint setup-demo">
      {rich('setup.welcome.demo', { link: <button type="button" className="link-button" onClick={demo}>{t('setup.welcome.demoLink')}</button> })}
    </p>}
  </>;
}

export const CREDENTIALS_FORM = 'setup-credentials';

/**
 * api_id and api_hash of the user's own Telegram app. Saved ones are kept
 * when both fields are left empty; the hash is never shown again.
 */
export function CredentialsPage({ info, refused, saved }: { info: ApiInfo | null; refused: string | null; saved: () => void }) {
  const { t } = useI18n();
  const [apiId, setApiId] = useState('');
  const [apiHash, setApiHash] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const keep = info?.source !== 'none' && !apiId.trim() && !apiHash.trim();

  useEffect(() => { setProblem(null); }, [apiId, apiHash]);

  function openMyTelegram() {
    invoke('open_my_telegram').catch((reason: unknown) => setProblem(errorText(toUserError(reason))));
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    if (saving) return;
    if (keep && info) { saved(); return; }
    if (!/^\d+$/.test(apiId.trim()) || Number(apiId.trim()) <= 0) { setProblem(t('setup.credentials.idInvalid')); return; }
    if (!/^[0-9a-fA-F]{32}$/.test(apiHash.trim())) { setProblem(t('setup.credentials.hashInvalid')); return; }
    setSaving(true);
    invoke('save_api_credentials', { apiId, apiHash }).then(() => { setApiHash(''); saved(); },
      (reason: unknown) => setProblem(errorText(toUserError(reason))))
      .finally(() => setSaving(false));
  }

  return <form id={CREDENTIALS_FORM} className="telegram-form" onSubmit={submit} noValidate>
    <p>{t('setup.credentials.intro')}</p>
    <ol className="setup-howto">
      <li>{rich('setup.credentials.step1', { link: <button type="button" className="link-button inline-link" onClick={openMyTelegram}>my.telegram.org<ExternalLink aria-hidden="true" /></button> })}</li>
      <li>{t('setup.credentials.step2')}
        <dl className="setup-form-guide">
          <dt>App title</dt><dd>{t('setup.credentials.appTitle')}</dd>
          <dt>Short name</dt><dd>{t('setup.credentials.shortName')}</dd>
          <dt>Platform</dt><dd>{t('setup.credentials.platform')}</dd>
        </dl>
        {t('setup.credentials.optional')}
      </li>
      <li>{t('setup.credentials.step3')}</li>
    </ol>
    {info?.source === 'development' && <p className="hint">{t('setup.credentials.development')}</p>}
    {/* The api_id is passed as text: an identifier, not a quantity to group. */}
    {info?.source === 'saved' && <p className="hint"><KeyRound aria-hidden="true" className="inline-icon" />{t('setup.credentials.saved', { id: info.apiId === null ? t('setup.credentials.unreadable') : String(info.apiId) })}</p>}
    {info?.source !== 'development' && <>
      <label>api_id
        <input value={apiId} inputMode="numeric" autoComplete="off" spellCheck={false} maxLength={12} placeholder="1234567"
          onChange={(event) => setApiId(event.target.value)} disabled={saving} autoFocus />
      </label>
      <label>api_hash
        <PasswordField value={apiHash} autoComplete="off" spellCheck={false} maxLength={64} placeholder={t('setup.credentials.hashPlaceholder')}
          onChange={(event) => setApiHash(event.target.value)} disabled={saving} />
      </label>
      <p className="hint">{t('setup.credentials.protected')}</p>
    </>}
    {(problem ?? refused) && <p role="alert" className="start-error">{problem ?? refused}</p>}
  </form>;
}

/** Last page: the archive is open. */
export function ReadyPage() {
  const { t } = useI18n();
  return <>
    <p>{t('setup.ready.intro')}</p>
    <ul className="setup-notes">
      <li><Check aria-hidden="true" /><span>{t('setup.ready.reopen')}</span></li>
      <li><Info aria-hidden="true" /><span>{t('setup.ready.settings')}</span></li>
    </ul>
  </>;
}

export function loadApiInfo(): Promise<ApiInfo> {
  return invoke<ApiInfo>('api_credentials');
}
