import { Check, ChevronDown, CircleAlert, CircleCheck, Clock3, FileCheck, LoaderCircle, ShieldCheck, Zap } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import {
  AUTO_CHECK_DAYS, checkFailure, checkPercent, checkRows, nextCheck, type AutoCheckDays, type CheckRow, type CheckScope, type CheckState,
  type CheckStatus, type Tone,
} from './archiveChecks';
import { problemLabel } from './CheckReport';
import { dateFormat, useI18n } from './i18n';
import { ErrorMessage } from './i18n/errors';
import { autoCheck, autoCheckCommand, offline, openVault, setAutoCheck, type Live } from './live';

const when = dateFormat({ dateStyle: 'medium', timeStyle: 'short' });
const day = dateFormat({ day: 'numeric', month: 'long' });

const ICONS = { ok: CircleCheck, warn: CircleAlert, none: Clock3, busy: LoaderCircle };

function ToneIcon({ tone }: { tone: Tone }) {
  const Icon = ICONS[tone];
  return <Icon className="check-icon" data-tone={tone} aria-hidden="true" />;
}

/** A button that opens a short menu; arrows, Esc and a click outside work. */
function MenuButton({ label, primary, wide, disabled, children }: {
  label: string; primary?: boolean; wide?: string; disabled?: boolean; children: (close: () => void) => ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const items = () => [...box.current?.querySelectorAll<HTMLButtonElement>('.check-menu button') ?? []];
  const close = () => { setOpen(false); box.current?.querySelector('button')?.focus(); };
  useEffect(() => {
    if (!open) return;
    (items().find((one) => one.getAttribute('aria-checked') === 'true') ?? items()[0])?.focus();
    const outside = (event: PointerEvent) => { if (!box.current?.contains(event.target as Node)) setOpen(false); };
    window.addEventListener('pointerdown', outside);
    return () => window.removeEventListener('pointerdown', outside);
  }, [open]);
  return <div ref={box} className="check-pick" onBlur={(event) => { if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false); }} onKeyDown={(event) => {
    if (!open) return;
    if (event.key === 'Escape') { event.stopPropagation(); close(); }
    const step = event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const all = items();
    all[(all.indexOf(document.activeElement as HTMLButtonElement) + step + all.length) % all.length]?.focus();
  }}>
    <button className={`action${primary ? ' primary' : ''}${wide ? ' wide' : ''}`} aria-haspopup="menu" aria-expanded={open} aria-label={wide ? `${wide}: ${label}` : undefined}
      disabled={disabled} onClick={() => setOpen(!open)}>{label}<ChevronDown aria-hidden="true" /></button>
    {open && <div className="check-menu" role="menu" aria-label={wide ?? label}>{children(close)}</div>}
  </div>;
}

/** The result of a row in words, without its date. */
function useRowText() {
  const { t } = useI18n();
  return (row: CheckRow, running: CheckState | null): string => {
    if (row.tone === 'busy') return t(running?.paused ? `settings.checks.paused.${running.paused}` : 'settings.checks.running');
    if (row.never) return t('settings.checks.never');
    if (row.id === 'catalog') return row.problems.length ? t('settings.checks.listProblems', { count: row.problems.length }) : t('settings.checks.inOrder');
    const n = (key: 'missing' | 'damaged' | 'unchecked' | 'toCheck' | 'present' | 'verified' | 'all', value: number) =>
      t(`settings.checks.${key}`, { count: value });
    const presence = row.id === 'presence';
    const parts = [];
    if (row.bad.count) parts.push(n(presence ? 'missing' : 'damaged', row.bad.count));
    else parts.push(row.whole ? n('all', row.good) : n(presence ? 'present' : 'verified', row.good));
    if (row.unchecked) parts.push(n(presence || row.bad.count ? 'unchecked' : 'toCheck', row.unchecked));
    return parts.join(', ');
  };
}

/** What is behind a row: the files with a problem, and those not checked. */
function Found({ row, size, start, disabled }: { row: CheckRow; size: (bytes: number) => string; start: (scope: CheckScope) => void; disabled: boolean }) {
  const { t } = useI18n();
  const presence = row.id === 'presence';
  const list = row.id === 'catalog' ? row.problems.map(problemLabel) : row.bad.names;
  const more = row.id === 'catalog' ? 0 : row.bad.count - row.bad.names.length;
  return <div className="check-more">
    {list.length > 0 && <div>
      <strong>{t(row.id === 'catalog' ? 'settings.checks.listTitle' : presence ? 'settings.checks.missingTitle' : 'settings.checks.damagedTitle')}</strong>
      <ul>{list.map((name, index) => <li key={index}>{name}</li>)}{more > 0 && <li>{t('settings.checks.more', { count: more })}</li>}</ul>
    </div>}
    {row.unchecked > 0 && <div className="settings-row">
      <div><strong>{t('settings.checks.uncheckedTitle')}</strong>
        <p className="hint">{presence ? t('settings.checks.presenceLeft', { count: row.unchecked })
          : t('settings.checks.contentLeft', { count: row.unchecked, size: size(row.uncheckedBytes) })}</p></div>
      <button className="action" disabled={disabled} onClick={() => start(presence ? 'presence' : 'unverified')}>{t(presence ? 'settings.checks.retry' : 'settings.checks.check')}</button>
    </div>}
  </div>;
}

function Running({ state, size, stop }: { state: CheckState; size: (bytes: number) => string; stop: () => void }) {
  const { t } = useI18n();
  const percent = checkPercent(state);
  return <div className="check-progress">
    <div className="progress-track" role="progressbar" aria-label={t('settings.checks.running')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
      <div className="progress-fill" style={{ width: `${percent ?? 0}%` }} /></div>
    <div className="settings-row">
      <span className="hint">{state.total === 0 ? '' : state.stage === 'content' ? t('settings.checks.progress', { done: size(state.done), total: size(state.total) }) : `${percent ?? 0}%`}</span>
      <button className="action check-stop" onClick={stop}>{t('settings.checks.stop')}</button>
    </div>
  </div>;
}

function Automatic({ live, status }: { live: Live; status: CheckStatus | undefined }) {
  const { t } = useI18n();
  const [days, setDays] = useState<AutoCheckDays>(autoCheck);
  const names: Record<AutoCheckDays, string> = { 0: t('settings.checks.everyNever'), 7: t('settings.checks.everyWeek'), 30: t('settings.checks.everyMonth') };
  const next = nextCheck(days, status, Date.now());
  function choose(value: AutoCheckDays) {
    setDays(value);
    setAutoCheck(value);
    void live.send(autoCheckCommand(value));
  }
  return <div className="settings-row check-auto">
    <div><strong>{t('settings.checks.automatic')}</strong>
      <p className="hint">{days === 0 ? t('settings.checks.onlyAsked') : next ? t('settings.checks.next', { date: day.format(next) }) : t('settings.checks.soon')}</p></div>
    <MenuButton label={names[days]} wide={t('settings.checks.automatic')}>{(close) => AUTO_CHECK_DAYS.map((value) =>
      <button key={value} role="menuitemradio" aria-checked={value === days} onClick={() => { choose(value); close(); }}>
        {value === days ? <Check aria-hidden="true" /> : <span />}{names[value]}</button>)}</MenuButton>
  </div>;
}

/** Checks of the archive (#124): three results, and one button for both kinds. */
export function ChecksCard({ live, size }: { live: Live; size: (bytes: number) => string }) {
  const { t } = useI18n();
  const text = useRowText();
  const [open, setOpen] = useState<CheckRow['id'] | null>(null);
  const { send } = live;
  const running = live.status?.snapshot?.check ?? null;
  const known = live.lastOk.check_status?.result as (CheckStatus & { vault_id?: string }) | undefined;
  // Not of the archive open before.
  const vault = openVault(live.status);
  const status = known?.vault_id === vault ? known : undefined;
  const ended = live.lastOk.archive_check_done;
  // Set aside once the user starts another, which may be stopped without an end.
  // One from before the card opened is old news.
  const refused = live.results.find((item) => item.command === 'start_check' && !item.ok);
  const [answered, setAnswered] = useState<unknown[]>([refused]);
  const failed = running ? null : refused && !answered.includes(refused) ? refused.error
    : ended && !answered.includes(ended) ? checkFailure(ended.result, vault, running) : null;
  // Read again when a part ends, and when files changed meanwhile.
  const generation = live.catalogGeneration;
  const stage = running?.stage;
  useEffect(() => { void send({ command: 'check_status' }); }, [send, stage, ended, generation, vault]);
  // The button pressed goes away with the change: the keyboard goes on from
  // the one that took its place.
  const card = useRef<HTMLElement>(null);
  const moving = useRef(false);
  const going = !!running;
  useEffect(() => {
    if (moving.current && (!document.activeElement || document.activeElement === document.body)) {
      card.current?.querySelector<HTMLElement>(going ? '.check-stop' : '.check-pick button')?.focus();
    }
    moving.current = false;
  }, [going]);
  const start = (scope: CheckScope) => { setOpen(null); setAnswered([ended, refused]); moving.current = true; void send({ command: 'start_check', scope }); };
  const away = offline(live);
  return <section ref={card} className="settings-card check-card" aria-labelledby="checks-title">
    <div className="settings-row">
      <h2 id="checks-title"><ShieldCheck aria-hidden="true" />{t('settings.checks.title')}</h2>
      {!running && <MenuButton label={t('settings.checks.check')} primary disabled={away || !status}>{(close) => <>
        <button role="menuitem" onClick={() => { close(); start('quick'); }}><Zap aria-hidden="true" /><span>{t('settings.checks.quick')}<span className="hint">{t('settings.checks.quickText')}</span></span></button>
        <button role="menuitem" onClick={() => { close(); start('full'); }}><FileCheck aria-hidden="true" /><span>{t('settings.checks.full')}<span className="hint">{t('settings.checks.fullText', { size: size(status?.bytes ?? 0) })}</span></span></button>
      </>}</MenuButton>}
    </div>
    <div className="check-rows">{checkRows(status, running).map((row) => {
      const body = <><ToneIcon tone={row.tone} /><span className="check-text"><strong>{t(`settings.checks.${row.id}`)}</strong>
        <span>{text(row, running)}{row.when && row.tone !== 'busy' && <span className="hint">{`, ${when.format(new Date(row.when))}`}</span>}</span></span></>;
      const opens = row.tone !== 'busy' && (row.bad.count > 0 || row.problems.length > 0 || row.unchecked > 0);
      const expanded = opens && open === row.id;
      return <div key={row.id}>
        {opens ? <button className="check-row" aria-expanded={expanded} onClick={() => setOpen(expanded ? null : row.id)}>{body}<ChevronDown className="check-chevron" aria-hidden="true" /></button>
          : <div className="check-row">{body}</div>}
        {running && row.tone === 'busy' && <Running state={running} size={size} stop={() => { moving.current = true; void send({ command: 'stop_check' }); }} />}
        {expanded && <Found row={row} size={size} start={start} disabled={away || !!running} />}
      </div>;
    })}</div>
    {failed && <ErrorMessage error={failed} />}
    <Automatic live={live} status={status} />
  </section>;
}
