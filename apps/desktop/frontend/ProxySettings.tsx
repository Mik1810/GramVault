import { invoke } from '@tauri-apps/api/core';
import { Globe, Link2, Loader2, Network, Send, Shield, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState, type ClipboardEvent, type FormEvent } from 'react';
import { createPortal } from 'react-dom';
import { useI18n } from './i18n';
import { errorText, toUserError, type UserError } from './i18n/errors';
import type { Live } from './live';
import { PasswordField } from './PasswordField';
import { fromFields, NO_FIELDS, PROTOCOLS, readLink, toFields, type Proxy, type ProxyFields, type ProxyInfo, type ProxyKind } from './proxy';
import { Go, Head, Quiet, SetupForm, useDelayed, Wrong } from './Setup';

type Way = 'link' | ProxyKind;
const WAYS: { id: Way; Icon: typeof Globe }[] = [
  { id: 'link', Icon: Link2 }, { id: 'mtproto', Icon: Send }, { id: 'socks5', Icon: Shield }, { id: 'http', Icon: Network },
];

/** Milliseconds without reaching Telegram before the saved proxy is said not to answer. */
const SILENT = 5000;

/** A link, or the fields of one protocol, and what becomes of them. */
function useProxyForm(saved: Proxy | null, done: () => void) {
  const [way, setWay] = useState<Way>(saved?.kind ?? 'link');
  const [link, setLink] = useState('');
  const [fields, setFields] = useState<ProxyFields>(saved ? toFields(saved) : NO_FIELDS);
  const [working, setWorking] = useState(false);
  const [trying, setTrying] = useState(false);
  const [error, setError] = useState<UserError | null>(null);
  // Closed while the proxy is tried: it is not saved any more.
  const here = useRef(true);
  useEffect(() => { here.current = true; return () => { here.current = false; }; }, []);

  const linked = readLink(link);
  // A link typed as the address counts too.
  const proxy = way === 'link' ? linked : readLink(fields.server) ?? fromFields(way, fields);
  const silent = error?.code === 'proxy_no_answer';
  const set = (name: keyof ProxyFields) => (event: { target: { value: string } }) => {
    const { value } = event.target;
    setError(null);
    setFields((previous) => ({ ...previous, [name]: value }));
  };

  /** A whole link pasted as the address fills every field. */
  function pasted(event: ClipboardEvent) {
    const whole = readLink(event.clipboardData.getData('text'));
    if (!whole) return;
    event.preventDefault();
    setError(null);
    setWay(whole.kind);
    setFields(toFields(whole));
  }

  function pick(next: Way) { setWay(next); setError(null); }

  async function save(work: () => Promise<void>) {
    setWorking(true);
    setError(null);
    try {
      await work();
      if (here.current) done();
    } catch (reason) {
      if (here.current) setError(toUserError(reason));
    } finally {
      if (here.current) setWorking(false);
    }
  }

  /** Tries the proxy before saving it, unless it is wanted `anyway`. */
  function submit(anyway: boolean) {
    if (!proxy || working) return;
    void save(async () => {
      if (!anyway) {
        setTrying(true);
        await invoke('proxy_test', { proxy }).finally(() => { if (here.current) setTrying(false); });
      }
      if (here.current) await invoke('proxy_save', { proxy });
    });
  }
  const typeLink = (value: string) => { setLink(value); setError(null); };

  return { way, link, fields, working, trying, error, linked, proxy, silent, set, pasted, pick, save, submit, typeLink };
}
type Form = ReturnType<typeof useProxyForm>;

/** Address, port and what the protocol asks for. */
function ProxyInputs({ form: { way, fields, working, set, pasted }, focus = false }: { form: Form; focus?: boolean }) {
  const { t } = useI18n();
  if (way === 'link') return null;
  return <>
    <div className="proxy-address">
      <label>{t('proxy.address')}<input value={fields.server} placeholder={t('proxy.addressExample')} autoComplete="off" spellCheck={false} disabled={working} autoFocus={focus} onPaste={pasted} onChange={set('server')} /></label>
      <label>{t('proxy.port')}<input value={fields.port} placeholder={PROTOCOLS[way].port} inputMode="numeric" autoComplete="off" maxLength={5} disabled={working} onChange={set('port')} /></label>
    </div>
    {way === 'mtproto'
      ? <label>{t('proxy.key')}<PasswordField value={fields.secret} autoComplete="off" spellCheck={false} disabled={working} onChange={set('secret')} /></label>
      : <div className="proxy-user">
        <label>{t('proxy.user')}<input value={fields.username} autoComplete="off" spellCheck={false} disabled={working} onChange={set('username')} /></label>
        <label>{t('proxy.password')}<PasswordField value={fields.password} autoComplete="off" disabled={working} onChange={set('password')} /></label>
      </div>}
  </>;
}

/**
 * Saving tries the proxy first; one that does not answer is saved by a
 * second press. `remove`, where given, takes the saved one away.
 */
function ProxyForm({ saved, cancel, done, remove }: { saved: Proxy | null; cancel: () => void; done: () => void; remove?: () => Promise<void> }) {
  const { t } = useI18n();
  const state = useProxyForm(saved, done);
  const { way, link, working, trying, error, linked, proxy, silent, pick, save, submit, typeLink } = state;
  const tabs = useRef<(HTMLButtonElement | null)[]>([]);
  const form = useRef<HTMLFormElement>(null);
  // Only when it opens: moving along the tabs keeps the focus on them.
  useEffect(() => { form.current?.querySelector<HTMLInputElement>('.proxy-fields input')?.focus(); }, []);
  // The button pressed was disabled meanwhile: back to it, now that it may say something else.
  useEffect(() => { if (error && !working && document.activeElement === document.body) form.current?.querySelector<HTMLButtonElement>('[type=submit]')?.focus(); }, [error, working]);

  function moveTab(key: string, index: number): boolean {
    const to = { ArrowRight: index + 1, ArrowLeft: index - 1, Home: 0, End: WAYS.length - 1 }[key];
    if (to === undefined) return false;
    const next = (to + WAYS.length) % WAYS.length;
    pick(WAYS[next].id);
    tabs.current[next]?.focus();
    return true;
  }

  return <form ref={form} className="telegram-form proxy-form" onSubmit={(event: FormEvent) => { event.preventDefault(); submit(silent); }}>
    <div role="tablist" aria-label={t('proxy.kind')} className="proxy-tabs">
      {WAYS.map(({ id, Icon }, index) => <button key={id} ref={(element) => { tabs.current[index] = element; }} type="button" role="tab"
        id={`proxy-tab-${id}`} aria-controls="proxy-fields" aria-selected={way === id} tabIndex={way === id ? 0 : -1} disabled={working}
        onClick={() => pick(id)} onKeyDown={(event) => { if (moveTab(event.key, index)) event.preventDefault(); }}>
        <Icon aria-hidden="true" />{id === 'link' ? t('proxy.link') : PROTOCOLS[id].name}
      </button>)}
    </div>
    <div role="tabpanel" id="proxy-fields" aria-labelledby={`proxy-tab-${way}`} className="proxy-fields">
      {way === 'link' ? <>
        <label>{t('proxy.linkLabel')}
          <input value={link} placeholder="https://t.me/proxy?…" autoComplete="off" spellCheck={false} disabled={working}
            onChange={(event) => typeLink(event.target.value)} /></label>
        {linked && <p className="hint">{t('proxy.recognised', { kind: PROTOCOLS[linked.kind].name, server: linked.server, port: String(linked.port) })}</p>}
      </> : <ProxyInputs form={state} />}
    </div>
    {trying && <p className="waiting" role="status"><Loader2 aria-hidden="true" />{t('proxy.trying')}</p>}
    {error && <p role="alert" className="start-error">{errorText(error)}</p>}
    <div className="dialog-actions">
      {remove && <button type="button" className="action proxy-remove" disabled={working} onClick={() => void save(remove)}>{t('proxy.remove')}</button>}
      <button type="button" className="action" disabled={working && !trying} onClick={cancel}>{t('proxy.cancel')}</button>
      <button type="submit" className="action primary" disabled={!proxy || working}>{t(silent ? 'proxy.saveAnyway' : 'proxy.save')}</button>
    </div>
  </form>;
}

/** Without a network of its own the PC cannot tell: that is not the proxy. */
function Silent({ live }: { live: Live }) {
  const { t } = useI18n();
  const down = useDelayed(live.status?.snapshot?.connection === 'Connecting', SILENT);
  return down ? <p role="alert" className="start-error">{t('proxy.down')}</p> : null;
}

/** The proxy in Settings, Account. It stays usable without a connection. */
export function ProxyCard({ live }: { live: Live }) {
  const { t } = useI18n();
  // Undefined until read.
  const [info, setInfo] = useState<ProxyInfo | null>();
  const [editing, setEditing] = useState<{ saved: Proxy | null } | null>(null);
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<UserError | null>(null);
  const [fresh, setFresh] = useState(false);
  // Every proxy saved has its own time to answer.
  const [saves, setSaves] = useState(0);
  const card = useRef<HTMLElement>(null);
  const edited = useRef(false);
  const read = () => invoke<ProxyInfo | null>('proxy_info').then(setInfo);
  useEffect(() => { read().catch((reason: unknown) => { setInfo(null); setError(toUserError(reason)); }); }, []);
  useEffect(() => {
    if (!fresh) return;
    const timer = window.setTimeout(() => setFresh(false), 4000);
    return () => window.clearTimeout(timer);
  }, [fresh]);
  // The form took the focus with it.
  useEffect(() => {
    if (editing) edited.current = true;
    else if (edited.current && !working) {
      edited.current = false;
      card.current?.querySelector<HTMLButtonElement>('.action')?.focus();
    }
  }, [editing, working]);

  async function run(work: () => Promise<unknown>) {
    setWorking(true);
    setError(null);
    setFresh(false);
    try { await work(); } catch (reason) { setError(toUserError(reason)); } finally { setWorking(false); }
  }
  const change = (command: string, values?: Record<string, unknown>) => void run(() => invoke(command, values).finally(read));

  const hint = <p className="hint">{t('proxy.hint')}</p>;

  return <section ref={card} className="settings-card">
    <div className="settings-switch-head">
      <h2 id="proxy-title"><Globe aria-hidden="true" />{t('proxy.title')}</h2>
      {info && !editing && <>
        <span className="settings-switch-state">{t(info.enabled ? 'proxy.on' : 'proxy.off')}</span>
        <button type="button" role="switch" className="switch" aria-checked={info.enabled} aria-labelledby="proxy-title" disabled={working}
          onClick={() => change('proxy_enable', { enabled: !info.enabled })}><span /></button>
      </>}
    </div>
    {(editing || info !== null) && hint}
    {editing ? <ProxyForm saved={editing.saved} cancel={() => setEditing(null)}
      done={() => { setEditing(null); setSaves((count) => count + 1); void run(read).then(() => setFresh(true)); }} />
      : info ? <>
        {info.enabled && <Silent key={saves} live={live} />}
        <div className="settings-row">
          <span className="proxy-saved">{t('proxy.saved', { kind: PROTOCOLS[info.kind].name, server: info.server, port: String(info.port) })}</span>
          <span className="actions">
            <button className="action" disabled={working} onClick={() => void run(async () => setEditing({ saved: await invoke<Proxy | null>('proxy_edit') }))}>{t('proxy.change')}</button>
            <button className="action" disabled={working} onClick={() => change('proxy_remove')}>{t('proxy.remove')}</button>
          </span>
        </div>
      </> : info === null && <div className="settings-row">{hint}<span className="actions"><button className="action" onClick={() => { setError(null); setEditing({ saved: null }); }}>{t('proxy.add')}</button>
        {/* One that cannot be read is still there. */}
        {error && <button className="action" disabled={working} onClick={() => change('proxy_remove')}>{t('proxy.remove')}</button>}</span></div>}
    {error && !editing && <p role="alert" className="start-error">{errorText(error)}</p>}
    {fresh && createPortal(<div className="toasts"><div className="toast" role="status" aria-live="polite">
      <span>{t('proxy.savedNotice')}</span>
      <button className="toast-close" aria-label={t('toast.close')} title={t('toast.close')} onClick={() => setFresh(false)}><X aria-hidden="true" /></button>
    </div></div>, document.body)}
  </section>;
}

/**
 * The same form away from Settings. A proxy already saved is there to change
 * or take away: before the sign-in there is no other place for it.
 */
export function ProxyDialog({ close, changed }: { close: () => void; changed: () => void }) {
  const { t } = useI18n();
  const dialog = useRef<HTMLDialogElement>(null);
  const [saved, setSaved] = useState<Proxy | null>();
  const [unread, setUnread] = useState(false);
  useLayoutEffect(() => {
    const element = dialog.current!;
    const opener = document.activeElement;
    element.showModal();
    return () => {
      element.close();
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, []);
  useEffect(() => { invoke<Proxy | null>('proxy_edit').then(setSaved, () => { setUnread(true); setSaved(null); }); }, []);
  return createPortal(<dialog ref={dialog} className="dialog-backdrop archive-dialog-shell" aria-labelledby="proxy-dialog-title"
    onCancel={(event) => { event.preventDefault(); close(); }}>
    <div className="dialog proxy-dialog">
      <h2 id="proxy-dialog-title">{t('proxy.use')}</h2>
      {saved !== undefined && <ProxyForm saved={saved} cancel={close} done={() => { close(); changed(); }}
        remove={saved || unread ? () => invoke<void>('proxy_remove') : undefined} />}
    </div>
  </dialog>, document.body);
}

/**
 * The proxy as a page of the setup: the link somebody gave, or its fields
 * by hand. One already saved is there to change or take away.
 */
export function ProxyPage({ done }: { done: () => void }) {
  const [saved, setSaved] = useState<Proxy | null>();
  const [unread, setUnread] = useState(false);
  useEffect(() => { invoke<Proxy | null>('proxy_edit').then(setSaved, () => { setUnread(true); setSaved(null); }); }, []);
  return saved === undefined ? null : <ProxyPageForm saved={saved} removable={!!saved || unread} done={done} />;
}

function ProxyPageForm({ saved, removable, done }: { saved: Proxy | null; removable: boolean; done: () => void }) {
  const { t } = useI18n();
  const form = useProxyForm(saved, done);
  const { way, link, working, trying, error, proxy, silent, pick, save, submit, typeLink } = form;
  const byLink = way === 'link';
  const wait = trying ? { slow: true, text: t('setup.proxy.trying') } : working ? { slow: false, text: '' } : null;
  return <>
    <Head title={t('proxy.use')}>{t(byLink ? 'setup.proxy.link' : 'setup.proxy.hand')}</Head>
    {!byLink && <div className="setup-kinds" role="tablist" aria-label={t('proxy.kind')}>{WAYS.flatMap(({ id }) => id === 'link' ? [] :
      <button type="button" role="tab" key={id} aria-selected={way === id} disabled={working} onClick={() => pick(id)}>{PROTOCOLS[id].name}</button>)}</div>}
    <SetupForm send={() => submit(false)} fields={<>
      {byLink ? <label>{t('proxy.linkLabel')}<input value={link} placeholder={`https://t.me/proxy?server=${t('proxy.addressExample')}&port=443…`} autoComplete="off" spellCheck={false}
        disabled={working} autoFocus onChange={(event) => typeLink(event.target.value)} /></label> : <ProxyInputs form={form} focus />}
      {error && <Wrong error={silent ? null : error}>{silent ? t(byLink ? 'setup.proxy.silentLink' : 'setup.proxy.silentHand') : errorText(error)}</Wrong>}
    </>}>
      <Go label={t(silent ? 'signIn.retry' : 'setup.next')} disabled={!proxy} wait={wait} />
    </SetupForm>
    {silent ? <Quiet disabled={working} run={() => submit(true)}>{t('setup.proxy.anyway')}</Quiet>
      : <Quiet disabled={working} run={() => pick(byLink ? 'mtproto' : 'link')}>{t(byLink ? 'setup.proxy.byHand' : 'setup.proxy.byLink')}</Quiet>}
    {removable && <Quiet disabled={working} run={() => void save(() => invoke<void>('proxy_remove'))}>{t('setup.proxy.remove')}</Quiet>}
  </>;
}
