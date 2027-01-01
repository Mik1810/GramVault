import { invoke } from '@tauri-apps/api/core';
import { Archive, ArrowLeft, BookOpen, BrushCleaning, ChartPie, ChevronRight, Code, DatabaseBackup, Download, ExternalLink, FileText, FolderOpen, FolderSync, HardDrive, Image, Info, KeyRound, Languages, LogOut, MessagesSquare, Monitor, Moon, Palette, Scale, Send, ShieldCheck, SlidersHorizontal, Sparkles, Sun, Trash2, Type, UserRound, Wrench } from 'lucide-react';
import { currentAppearance, saveAppearance, type Appearance } from './appearance';
import { DiscreteSlider } from './DiscreteSlider';
import { LIST_DENSITIES, listDensity, setListDensity } from './listDensity';
import { openingAnimation, setOpeningAnimation } from './opening';
import { PICTURE_FITS, previews, setPreviews, type PreviewSetting } from './previews';
import { archiveTitle } from './Archives';
import { autoSaved, onReadSaved, readChats, readSaved, setAutoSaved, setReadChats, setReadSaved } from './readSaved';
import { TEXT_SIZES, setTextSize, textSize } from './textSize';
import { explorerAvailable, explorerOn, paneState, setExplorer, setPane, type PaneState } from './shellFolders';
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { ChecksCard } from './ChecksCard';
import { CatalogCheckReport, catalogProblems, CheckReport, checkProblems } from './CheckReport';
import { ExportCard } from './ExportCard';
import { readCatalogCheck } from './catalogCheck';
import { readRestoreCheck, type RestoreCheck } from './restoreCheck';
import { RebuildBar } from './RebuildBar';
import { loadApiInfo, type ApiInfo } from './Setup';
import { dateFormat, numberFormat, useI18n, type Key } from './i18n';
import { absolutePath, examplePath } from './platform';
import { ErrorDetails, ErrorMessage, errorText, toUserError, type UserError } from './i18n/errors';
import { LanguagePicker } from './i18n/LanguagePicker';
import { PasswordField } from './PasswordField';
import { ProxyCard } from './ProxySettings';
import { useFromStore } from './storeInstall';
import { NoticeToast } from './NoticeToast';
import { SyncSettings } from './SyncSettings';
import { UpdatesCard } from './UpdateNotice';
import {
  autoCheckpoint, autoCheckpointCommand, CHECKPOINT_STEPS, commandLabel, connectionLabel, downloadDir, isLightRead, offline, openVault,
  purgeRemote, setAutoCheckpoint, setDownloadDir, setPurgeRemote, type AutoCheckpointSetting, type Live,
} from './live';
import { checkpointButton } from './checkpointButton';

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

const APPEARANCES = [
  { value: 'light', Icon: Sun },
  { value: 'dark', Icon: Moon },
  { value: 'system', Icon: Monitor },
] as const;

function AppearanceCard() {
  const { t } = useI18n();
  const [selected, setSelected] = useState(currentAppearance);
  function choose(value: Appearance) {
    if (selected === value) return;
    setSelected(value);
    saveAppearance(value);
  }

  return <section className="settings-card appearance-card">
    <h2 id="appearance-title"><Palette aria-hidden="true" />{t('settings.appearance.title')}</h2>
    <div className="appearance-choices" role="group" aria-labelledby="appearance-title">
      {APPEARANCES.map(({ value, Icon }) =>
        <button key={value} className="action" type="button" aria-pressed={selected === value} onClick={() => choose(value)}>
          <Icon aria-hidden="true" />{t(`settings.appearance.${value}`)}
        </button>
      )}
    </div>
  </section>;
}

/** The silk at launch; without it, only the logo and the loading. */
function OpeningCard() {
  const { t } = useI18n();
  const [on, setOn] = useState(openingAnimation);
  function toggle() {
    setOn(!on);
    setOpeningAnimation(!on);
  }
  return <section className="settings-card">
    <div className="settings-switch-head">
      <h2 id="opening-title"><Sparkles aria-hidden="true" />{t('settings.opening.title')}</h2>
      <span className="settings-switch-state">{on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby="opening-title" onClick={toggle}><span /></button>
    </div>
    <p className="hint">{t('settings.opening.hint')}</p>
  </section>;
}

/** Small pictures in the grid (#121): whether, and how they sit in the cell. */
function PreviewsCard() {
  const { t } = useI18n();
  const [setting, setSetting] = useState(previews);
  function change(next: PreviewSetting) {
    setSetting(next);
    setPreviews(next);
  }
  return <section className="settings-card">
    <div className="settings-switch-head">
      <h2 id="previews-title"><Image aria-hidden="true" />{t('settings.previews.title')}</h2>
      <span className="settings-switch-state">{setting.on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={setting.on} aria-labelledby="previews-title"
        onClick={() => change({ ...setting, on: !setting.on })}><span /></button>
    </div>
    <p className="hint">{t('settings.previews.hint')}</p>
    <div className="appearance-choices" role="group" aria-label={t('settings.previews.fit')}>
      {PICTURE_FITS.map((fit) =>
        <button key={fit} className="action" type="button" disabled={!setting.on} aria-pressed={setting.fit === fit} onClick={() => change({ ...setting, fit })}>
          {t(`settings.previews.${fit}`)}
        </button>
      )}
    </div>
  </section>;
}

/** The import from the Saved Messages: turned off, it stops where it is. */
function ReadSavedCard({ live }: { live: Live }) {
  const { t } = useI18n();
  const on = useSyncExternalStore(onReadSaved, readSaved);
  const auto = useSyncExternalStore(onReadSaved, autoSaved);
  const importing = !!live.status?.snapshot?.saved;
  const vault = openVault(live.status);
  const ready = !!vault && live.status?.snapshot?.connection === 'Ready';
  return <section className="settings-card">
    <div className="settings-switch-head">
      <h2 id="read-saved-title"><Send aria-hidden="true" />{t('settings.readSaved.title')}</h2>
      <span className="settings-switch-state">{on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby="read-saved-title"
        onClick={() => setReadSaved(!on)}><span /></button>
    </div>
    <p className="hint">{t(on && importing ? 'settings.readSaved.importing' : 'settings.readSaved.hint')}</p>
    <div className="auto-saved" data-off={!on || undefined}>
      <div className="settings-switch-head">
        <h3 id="auto-saved-title">{t('settings.autoSaved.title')}</h3>
        <span className="settings-switch-state">{auto ? t('settings.on') : t('settings.off')}</span>
        <button type="button" role="switch" className="switch" aria-checked={!!auto} aria-labelledby="auto-saved-title" disabled={!on || (!auto && !ready)}
          onClick={() => setAutoSaved(auto || !vault ? null : { vault, since: Date.now(), name: archiveTitle(live) })}><span /></button>
      </div>
      <p className="hint">{!on ? t('settings.autoSaved.first')
        : auto?.name ? t('settings.autoSaved.into', { name: auto.name })
          : auto && auto.vault !== vault ? t('settings.autoSaved.other') : auto || ready ? t('settings.autoSaved.hint') : t('settings.autoSaved.closed')}</p>
    </div>
  </section>;
}

/** The import from the chats the user chooses (#144), in the same way. */
function ReadChatsCard({ live }: { live: Live }) {
  const { t } = useI18n();
  const on = useSyncExternalStore(onReadSaved, readChats);
  const importing = !!live.status?.snapshot?.saved;
  return <section className="settings-card">
    <div className="settings-switch-head">
      <h2 id="read-chats-title"><MessagesSquare aria-hidden="true" />{t('settings.readChats.title')}</h2>
      <span className="settings-switch-state">{on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby="read-chats-title"
        onClick={() => setReadChats(!on)}><span /></button>
    </div>
    <p className="hint">{t(on && importing ? 'settings.readChats.importing' : 'settings.readChats.hint')}</p>
  </section>;
}

function ListDensityCard() {
  const { t } = useI18n();
  const [density, setDensity] = useState(listDensity);
  const options = LIST_DENSITIES.map(({ id, height }) => {
    const label = t(`settings.density.${id}`);
    return { label, valueText: t('settings.density.value', { label, height }) };
  });
  return <section className="settings-card density-card">
    <h2><FolderOpen aria-hidden="true" />{t('settings.density.title')}</h2>
    <DiscreteSlider id="list-density" label={t('settings.density.height')}
      options={options} selected={LIST_DENSITIES.indexOf(density)} onSelect={(index) => {
        const next = LIST_DENSITIES[index];
        setDensity(next);
        setListDensity(next);
      }} />
  </section>;
}

/** The size of the window's text, on this PC. */
function TextSizeCard() {
  const { t } = useI18n();
  const [size, setSize] = useState(textSize);
  const options = TEXT_SIZES.map(({ id, px }) => {
    const label = t(`settings.textSize.${id}`);
    return { label, valueText: t('settings.textSize.value', { label, size: px }) };
  });
  return <section className="settings-card density-card">
    <h2><Type aria-hidden="true" />{t('settings.textSize.title')}</h2>
    <DiscreteSlider id="text-size" label={t('settings.textSize.size')}
      options={options} selected={TEXT_SIZES.indexOf(size)} onSelect={(index) => {
        const next = TEXT_SIZES[index];
        setSize(next);
        setTextSize(next);
      }} />
  </section>;
}

/** Windows only: the archives as folders in File Explorer (#52). */
function ExplorerCard({ live }: { live: Live }) {
  const { t } = useI18n();
  const [on, setOn] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<UserError | null>(null);
  const signedIn = !!live.status?.snapshot?.account_verified;
  useEffect(() => { void explorerOn().then(setOn, () => setOn(false)); }, []);
  const toggle = () => {
    if (on === null || busy) return;
    setBusy(true);
    setProblem(null);
    void setExplorer(!on).then(setOn, (reason: unknown) => setProblem(toUserError(reason))).finally(() => setBusy(false));
  };
  return <section className="settings-card">
    <div className="settings-switch-head">
      <h2 id="explorer-title"><FolderOpen aria-hidden="true" />{t('shellFolders.title')}</h2>
      <span className="settings-switch-state">{on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={!!on} aria-labelledby="explorer-title"
        disabled={on === null || busy || (!on && !signedIn)} onClick={toggle}><span /></button>
    </div>
    <p className="hint">{t('shellFolders.hint')}</p>
    {!on && !signedIn && <p className="hint">{t('shellFolders.signIn')}</p>}
    {problem && <p role="alert" className="error">{t('shellFolders.failed', { error: errorText(problem) })}</p>}
    <PaneSetting />
  </section>;
}

/**
 * Windows only: GramVault next to OneDrive in File Explorer's navigation
 * pane. Turning it on trusts GramVault's own certificate (one administrator
 * prompt) and installs a small package; it shows from the next launch.
 */
function PaneSetting() {
  const { t } = useI18n();
  const [state, setState] = useState<PaneState | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<UserError | null>(null);
  useEffect(() => { void paneState().then(setState, () => setState(null)); }, []);
  const store = useFromStore();
  const on = !!state?.installed;
  const toggle = () => {
    if (!state || busy) return;
    setBusy(true);
    setProblem(null);
    void setPane(!on).then(setState, (reason: unknown) => setProblem(toUserError(reason))).finally(() => setBusy(false));
  };
  // From the Store the package already gives the entry (#70).
  if (store !== false) return null;
  return <div className="settings-subsetting">
    <div className="settings-switch-head">
      <h3 id="pane-title">{t('shellFolders.pane.title')}</h3>
      <span className="settings-switch-state">{on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby="pane-title"
        disabled={!state?.available || busy} onClick={toggle}><span /></button>
    </div>
    <p className="hint">{t('shellFolders.pane.hint')}</p>
    {state && !state.available && <p className="hint">{t('shellFolders.pane.unavailable')}</p>}
    {state && state.installed !== state.active && <p className="hint attention">{t('shellFolders.pane.restart')}</p>}
    {state?.cancelled && <p className="hint">{t('shellFolders.pane.cancelled')}</p>}
    {problem && <p role="alert" className="error">{t('shellFolders.pane.failed', { error: errorText(problem) })}</p>}
  </div>;
}

/** The rows of the About card: web pages open in the browser, license files beside the app. */
const aboutRows: { item: string; Icon: typeof BookOpen; title: Key; text: Key; web: boolean }[] = [
  { item: 'guide', Icon: BookOpen, title: 'settings.about.guide', text: 'settings.about.guideText', web: true },
  { item: 'privacy', Icon: ShieldCheck, title: 'settings.about.privacy', text: 'settings.about.privacyText', web: true },
  { item: 'source', Icon: Code, title: 'settings.about.source', text: 'settings.about.sourceText', web: true },
  { item: 'license', Icon: Scale, title: 'settings.about.license', text: 'settings.about.licenseText', web: false },
  { item: 'notices', Icon: FileText, title: 'settings.about.notices', text: 'settings.about.noticesText', web: false },
];

/**
 * Version, the Telegram notice, the license, and links to the guide, the
 * privacy page and the source code. Every button opens a fixed address or
 * one of the two license files installed beside the app.
 */
function AboutCard() {
  const { t } = useI18n();
  const [version, setVersion] = useState<string | null>(null);
  const [problem, setProblem] = useState<UserError | null>(null);
  useEffect(() => { void invoke<string>('app_version').then(setVersion, () => setVersion(null)); }, []);
  const open = (item: string) => {
    setProblem(null);
    invoke('open_about', { item }).catch((reason: unknown) => setProblem(toUserError(reason)));
  };
  const preRelease = !!version && version.startsWith('0.');
  return <section className="settings-card">
    <h2><Info aria-hidden="true" />{t('settings.about.title')}</h2>
    <div className="about-version"><strong>GramVault {version ?? ''}</strong>{preRelease && <span className="about-tag">{t('settings.about.preRelease')}</span>}</div>
    <p className="hint">{t('settings.about.telegram')}</p>
    <ul className="about-rows">
      {aboutRows.map(({ item, Icon, title, text, web }) => <li key={item}>
        <button type="button" onClick={() => open(item)}>
          <Icon aria-hidden="true" className="about-icon" />
          <span className="about-text"><strong>{t(title)}</strong><span>{t(text)}</span></span>
          {web ? <ExternalLink aria-hidden="true" className="about-end" /> : <ChevronRight aria-hidden="true" className="about-end" />}
        </button>
      </li>)}
    </ul>
    <ErrorMessage error={problem} className="error" />
  </section>;
}

const when = dateFormat({ dateStyle: 'short', timeStyle: 'short' });
const count = numberFormat({ useGrouping: true });

type CheckpointStatus = {
  head_seq: number; last_seq: number | null; last_at: string | null; since: number;
  /** #65: the frequency the size of this archive calls for; it wins over the slider when larger. */
  balanced_every?: number;
  /** #65: complete checkpoints beyond the two the cleanup keeps. */
  superseded?: number;
};

/**
 * Automatic checkpoints: a switch, the frequency on a slider (shown only when
 * on), the newest checkpoint and a button to make one now.
 */
function CheckpointCard({ live, busy, open }: { live: Live; busy: string | null; open: boolean }) {
  const { t } = useI18n();
  const [setting, setSetting] = useState<AutoCheckpointSetting>(autoCheckpoint);
  const send = live.send;
  const status = live.lastOk.checkpoint_status?.result as CheckpointStatus | undefined;
  const { making, failed } = checkpointButton(busy, live.status?.snapshot?.checkpointing, live.results);

  // Read the status when the page opens, and again after a checkpoint.
  const latest = live.results.find((item) => ['create_checkpoint', 'auto_checkpoint_done', 'checkpoints_pruned'].includes(item.command));
  useEffect(() => {
    if (open) void send({ command: 'checkpoint_status' });
  }, [open, send, latest]);

  function change(next: AutoCheckpointSetting) {
    setSetting(next);
    setAutoCheckpoint(next);
    void send(autoCheckpointCommand(next));
  }

  const step = CHECKPOINT_STEPS.indexOf(setting.every as (typeof CHECKPOINT_STEPS)[number]);
  const options = CHECKPOINT_STEPS.map((value) => ({
    label: count.format(value), valueText: t('settings.checkpoint.changes', { count: value }),
  }));
  const age = status && (status.since === 0 ? t('settings.checkpoint.upToDate') : t('settings.checkpoint.ago', { count: status.since }));
  return <>
  <section className="settings-card checkpoint-card">
    <div className="settings-switch-head">
      <h2 id="auto-checkpoint-title"><DatabaseBackup aria-hidden="true" />{t('settings.checkpoint.title')}</h2>
      <span className="settings-switch-state">{setting.on ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={setting.on} aria-labelledby="auto-checkpoint-title"
        onClick={() => change({ ...setting, on: !setting.on })}><span /></button>
    </div>
    <p className="hint">{t('settings.checkpoint.hint')}</p>
    {setting.on && <DiscreteSlider id="checkpoint-every" label={t('settings.checkpoint.frequency')}
      options={options} selected={step} onSelect={(index) => change({ ...setting, every: CHECKPOINT_STEPS[index] })}>
      <p className="hint">{t('settings.checkpoint.restoreHint')}</p>
      {status?.balanced_every !== undefined && status.balanced_every > setting.every
        && <p className="hint">{t('settings.checkpoint.balanced', { count: count.format(status.balanced_every) })}</p>}
    </DiscreteSlider>}
    <div className="settings-row">
      <span className={failed && !making ? 'error' : 'hint'}>
        {failed && !making ? t('settings.checkpoint.failed', { error: errorText(failed.error) })
          : !status ? t('settings.checkpoint.reading')
            : status.last_seq === null ? t('settings.checkpoint.none', { count: status.since })
              : status.last_at ? t('settings.checkpoint.lastAt', { age: age ?? '', date: when.format(new Date(status.last_at)) })
                : t('settings.checkpoint.last', { age: age ?? '' })}
      </span>
      <button className="action" disabled={!open || making || (!!busy && !isLightRead(busy))} onClick={() => void send({ command: 'create_checkpoint' })}>
        {making ? t('settings.checkpoint.running') : t('settings.checkpoint.now')}
      </button>
    </div>
  </section>
  <section className="settings-card">
    <div className="settings-switch-head">
      <h2 id="prune-checkpoints-title"><BrushCleaning aria-hidden="true" />{t('settings.checkpoint.pruneTitle')}</h2>
      <span className="settings-switch-state">{setting.prune ? t('settings.on') : t('settings.off')}</span>
      <button type="button" role="switch" className="switch" aria-checked={setting.prune === true} aria-labelledby="prune-checkpoints-title"
        onClick={() => change({ ...setting, prune: !setting.prune })}><span /></button>
    </div>
    <p className="hint">{t('settings.checkpoint.pruneHint')}</p>
    {status?.superseded !== undefined && status.superseded > 0
      && <p className="hint">{t('settings.checkpoint.superseded', { count: status.superseded })}</p>}
  </section>
  </>;
}

const bytes = numberFormat({ maximumFractionDigits: 1 });

function size(value: number) {
  if (value >= 1e9) return `${bytes.format(value / 1e9)} GB`;
  if (value >= 1e6) return `${bytes.format(value / 1e6)} MB`;
  return `${bytes.format(value / 1e3)} KB`;
}

type Amount = { count: number; bytes: number };
type Space = { files?: Amount; trash?: Amount };

/** What the archive's files take, read from the catalog once per visit. */
function SpaceCard({ live }: { live: Live }) {
  const { t } = useI18n();
  const asked = useRef(false);
  const send = live.send;
  useEffect(() => {
    if (asked.current) return;
    asked.current = true;
    void send({ command: 'storage_space' });
  }, [send]);
  const space = live.lastOk.storage_space?.result as Space | undefined;
  const of = (value?: Amount) => ({ count: value?.count ?? 0, size: size(value?.bytes ?? 0) });
  return <section className="settings-card space-card">
    <h2><ChartPie aria-hidden="true" />{t('settings.space.title')}</h2>
    {!space ? <p className="hint" role="status">{t('settings.space.reading')}</p> :
      <dl className="usage">
        <div><dt>{t('settings.space.files')}</dt><dd>{t('settings.space.filesValue', of(space.files))}</dd></div>
        <div><dt>{t('settings.space.trash')}</dt><dd>{t('settings.space.trashValue', of(space.trash))}</dd></div>
      </dl>
    }
  </section>;
}

/**
 * The tools of Maintenance (#95), after the archive checks (#124). The one
 * people need comes first, in plain words; the detailed tools stay for bug reports. The queue of changes
 * waiting is shown by Transfers.
 */
type Tool = { command: string; extra?: Record<string, unknown>; title: Key; text: Key; run?: Key };
const checkTools: Tool[] = [
  { command: 'verify_restore', title: 'settings.maintenance.tryRestore', text: 'settings.maintenance.tryRestoreText', run: 'settings.maintenance.tryRestoreRun' },
];
const technicalTools: Tool[] = [
  { command: 'vault_status', title: 'settings.maintenance.vaultStatus', text: 'settings.maintenance.vaultStatusText' },
  { command: 'reconcile', extra: { copy_checks: 20 }, title: 'settings.maintenance.reconcile', text: 'settings.maintenance.reconcileText' },
  { command: 'check_catalog', title: 'settings.maintenance.checkCatalog', text: 'settings.maintenance.checkCatalogText' },
  { command: 'drain_uploads', title: 'settings.maintenance.drainUploads', text: 'settings.maintenance.drainUploadsText' },
];
const tools: Tool[] = [...checkTools, ...technicalTools];

/** Try a restore in words: what differs from this PC, or that it matches and where it started. */
function restoreSummary(check: RestoreCheck, t: ReturnType<typeof useI18n>['t']): string {
  if (check.problems.length) {
    const problems = check.problems.map(({ code, count }) => t(`settings.maintenance.restoreProblems.${code}`, { count }));
    return t('settings.maintenance.restoreDiffers', { problems: problems.join(' - ') });
  }
  return check.checkpoint === null
    ? t('settings.maintenance.restoreSameFromStart', { count: check.replayed })
    : t('settings.maintenance.restoreSameFromCheckpoint', { count: check.replayed });
}

/** One tool: what it does, its button, and its outcome in its own row. */
function ToolRow({ tool, live, busy, open }: { tool: Tool; live: Live; busy: string | null; open: boolean }) {
  const { t } = useI18n();
  const last = live.results.find((item) => tools.some((one) => one.command === item.command));
  const running = busy === tool.command;
  // The outcome stays in the tool's own row: a floating notice would
  // cover the rows below it when the window is low.
  const outcome = !running && last?.command === tool.command ? last : null;
  // The checks explain what they found; the other tools only finish.
  const checks = tool.command === 'reconcile' || tool.command === 'check_catalog';
  const restore = tool.command === 'verify_restore' && outcome?.ok ? readRestoreCheck(outcome.result) : null;
  const problems = !outcome?.ok ? []
    : tool.command === 'reconcile' ? checkProblems(outcome.result)
      : tool.command === 'check_catalog' ? catalogProblems(outcome.result) : [];
  // A catalog check fails on errors only; its warnings are things to know.
  const failed = !!outcome && (!outcome.ok || (tool.command === 'reconcile' && problems.length > 0)
    || (tool.command === 'check_catalog' && !readCatalogCheck(outcome.result).ok) || !!restore?.problems.length);
  return <li>
    <div className="tool-row">
      <div><strong>{t(tool.title)}</strong><p className="hint">{t(tool.text)}</p></div>
      <button className="action" disabled={!!busy || !open} onClick={() => void live.send({ command: tool.command, ...tool.extra })}>
        {running ? t('settings.maintenance.running') : t(tool.run ?? 'settings.maintenance.run')}
      </button>
    </div>
    {running && tool.command === 'verify_restore' && live.status?.rebuild
      && <div className="tool-progress" role="status"><RebuildBar rebuild={live.status.rebuild} transfer={live.status.transfer} /></div>}
    {outcome && <div className={`tool-result${failed ? ' failed' : ''}`} role="status">
      <span>{!outcome.ok ? errorText(outcome.error)
        : restore ? restoreSummary(restore, t)
        : !checks ? t('settings.maintenance.done')
          : problems.length ? t('settings.maintenance.toKnow', { problems: problems.join(' - ') }) : t('settings.maintenance.allGood')}</span>
      {outcome.ok && outcome.result !== null && (tool.command === 'reconcile'
        ? <CheckReport result={outcome.result} />
        : tool.command === 'check_catalog' ? <CatalogCheckReport result={outcome.result} />
          : <details><summary>{t('settings.maintenance.details')}</summary><pre>{JSON.stringify(outcome.result, null, 2)}</pre></details>)}
      {!outcome.ok && <ErrorDetails error={outcome.error} />}
    </div>}
  </li>;
}

function MaintenanceCards({ live, busy, open }: { live: Live; busy: string | null; open: boolean }) {
  const { t } = useI18n();
  return <>
    {open && <ChecksCard live={live} size={size} />}
    <section className="settings-card" aria-label={t('settings.maintenance.title')}>
      <ul className="tool-list">
        {checkTools.map((tool) => <ToolRow key={tool.command} tool={tool} live={live} busy={busy} open={open} />)}
      </ul>
    </section>
    <details className="settings-card settings-technical">
      <summary>
        <span className="settings-technical-text"><strong>{t('settings.maintenance.technical')}</strong><span className="hint">{t('settings.maintenance.technicalText')}</span></span>
        <ChevronRight aria-hidden="true" className="settings-technical-arrow" />
      </summary>
      <ul className="tool-list">
        {technicalTools.map((tool) => <ToolRow key={tool.command} tool={tool} live={live} busy={busy} open={open} />)}
      </ul>
    </details>
  </>;
}

function ArchivePasswordCard({ live, vault, busy }: { live: Live; vault: string; busy: string | null }) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [password, setPassword] = useState('');
  const [repeat, setRepeat] = useState('');
  const [after, setAfter] = useState<number | null>(null);
  const latest = live.results.find((item) => item.command === 'change_archive_password');
  const outcome = after !== null && latest && latest.id > after ? latest : null;
  const length = Array.from(password).length;
  const valid = length >= 12 && length <= 1024 && !!password.trim() && password === repeat;
  const running = submitting || busy === 'change_archive_password';

  function clearPassword() {
    setPassword('');
    setRepeat('');
  }

  return <section className="settings-card">
    <h2><KeyRound aria-hidden="true" />{t('settings.archivePassword.title')}</h2>
    <p className="hint">{t('settings.archivePassword.hint')}</p>
    {editing && !outcome?.ok
      ? <form className="archive-encryption-details" onSubmit={(event) => {
        event.preventDefault();
        if (!valid || busy || submitting) return;
        setAfter(latest?.id ?? 0);
        setSubmitting(true);
        void live.send({ command: 'change_archive_password', confirm_vault_id: vault, password })
          .then((accepted) => { if (accepted) clearPassword(); })
          .finally(() => setSubmitting(false));
      }}>
        <label>{t('settings.archivePassword.newPassword')}
          <PasswordField autoComplete="new-password" value={password} required disabled={running}
            onChange={(event) => setPassword(event.target.value)} />
        </label>
        <label>{t('archiveEncryption.repeat')}
          <PasswordField autoComplete="new-password" value={repeat} required disabled={running}
            onChange={(event) => setRepeat(event.target.value)} />
        </label>
        <p className="hint">{t(repeat && password !== repeat ? 'archiveEncryption.mismatch' : 'settings.archivePassword.requirements')}</p>
        <div className="actions">
          <button type="submit" className="action primary" disabled={!valid || !!busy || submitting}>
            {t(running ? 'settings.archivePassword.saving' : 'settings.archivePassword.change')}
          </button>
          <button type="button" className="action" disabled={running} onClick={() => {
            setEditing(false);
            setAfter(null);
            clearPassword();
          }}>{t('settings.archivePassword.cancel')}</button>
        </div>
      </form>
      : <div className="actions">
        <button className="action" disabled={!!busy} onClick={() => { setEditing(true); setAfter(null); }}>
          {t('settings.archivePassword.change')}
        </button>
      </div>}
    {outcome && !running && (outcome.ok
      ? <p className="hint" role="status">{t('settings.archivePassword.saved')}</p>
      : <ErrorMessage error={outcome.error} />)}
  </section>;
}

/** The sections of Settings (#95), in the order of the navigation. */
const SECTIONS = [
  { id: 'general', Icon: SlidersHorizontal },
  { id: 'files', Icon: HardDrive },
  { id: 'sync', Icon: FolderSync },
  { id: 'archive', Icon: Archive },
  { id: 'account', Icon: UserRound },
  { id: 'maintenance', Icon: Wrench },
  { id: 'about', Icon: Info },
] as const;
type SectionId = (typeof SECTIONS)[number]['id'];

export function Advanced({ live, back, changeCredentials }: { live: Live; back: () => void; changeCredentials: () => void }) {
  // The whole page redraws when the language changes here.
  const { t } = useI18n();
  const [section, setSection] = useState<SectionId>('general');
  const tabs = useRef<(HTMLButtonElement | null)[]>([]);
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
  const encryptedVault = snapshot?.vault_encrypted ? (snapshot.selection ?? snapshot.saved_selection)?.vault_id : null;
  const chat = (snapshot?.selection ?? snapshot?.saved_selection)?.chat_id;
  const channels = (live.lastOk.list_channels?.result as { channels?: { chat_id: number; title: string }[] } | undefined)?.channels;
  const archiveName = channels?.find((channel) => channel.chat_id === chat)?.title;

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
  const usage = usageResult?.result as { tdlib_bytes?: number | null } | undefined;

  function saveFolder(path: string) {
    const value = path.trim();
    setDownloadDir(value || null);
    setFolder(value);
    setSaved(true);
    window.setTimeout(() => setSaved(false), 2500);
  }

  /** Arrows, Home and End move between sections, as in a vertical tab list. */
  function moveTab(key: string, index: number) {
    const last = SECTIONS.length - 1;
    const next = key === 'ArrowDown' ? (index === last ? 0 : index + 1) : key === 'ArrowUp' ? (index === 0 ? last : index - 1)
      : key === 'Home' ? 0 : key === 'End' ? last : null;
    if (next === null) return false;
    setSection(SECTIONS[next].id);
    tabs.current[next]?.focus();
    return true;
  }

  const custom = folder.trim();
  const invalid = custom !== '' && !absolutePath(custom);

  const scope: Record<SectionId, string | null> = {
    general: t('settings.sections.thisPc'),
    files: t('settings.sections.thisPc'),
    sync: !open ? t('settings.sections.archiveClosed')
      : archiveName ? t('settings.sections.archiveOf', { name: archiveName }) : t('settings.sections.archiveOpen'),
    archive: !open ? t('settings.sections.archiveClosed')
      : archiveName ? t('settings.sections.archiveOf', { name: archiveName }) : t('settings.sections.archiveOpen'),
    account: t('settings.sections.accountHint'),
    maintenance: open ? t('settings.sections.maintenanceHint') : t('settings.sections.archiveClosed'),
    about: null,
  };

  function content() {
    switch (section) {
      case 'general': return <>
        <LanguageCard />
        <AppearanceCard />
        <OpeningCard />
        <TextSizeCard />
        <ListDensityCard />
        <PreviewsCard />
        {explorerAvailable && <ExplorerCard live={live} />}
      </>;
      case 'files': return <>
        <section className="settings-card">
          <h2><Download aria-hidden="true" />{t('settings.download.title')}</h2>
          <p className="hint">{systemDir ? t('settings.download.hintWith', { path: systemDir }) : t('settings.download.hint')}</p>
          <form className="inline-form" onSubmit={(event) => { event.preventDefault(); if (!invalid) saveFolder(folder); }}>
            <input aria-label={t('settings.download.label')} value={folder} placeholder={systemDir ?? examplePath} spellCheck={false}
              onChange={(event) => { setFolder(event.target.value); setSaved(false); }} />
            <button type="button" className="action" onClick={() => void invoke<string | null>('pick_folder', { title: t('pickers.downloads') }).then((picked) => { if (picked) saveFolder(picked); }, () => undefined)}>{t('settings.download.browse')}</button>
            <button className="action primary" disabled={invalid}>{t('settings.download.save')}</button>
          </form>
          <div className="settings-row">
            <span className={invalid ? 'error' : 'hint'}>{invalid ? t('settings.download.invalid', { example: examplePath }) : saved ? t('settings.download.saved') : custom ? t('settings.download.custom') : t('settings.download.default')}</span>
            {custom && <button className="link-button" onClick={() => saveFolder('')}>{t('settings.download.useDefault')}</button>}
          </div>
        </section>
        <section className="settings-card">
          <h2><HardDrive aria-hidden="true" />{t('settings.disk.title')}</h2>
          <dl className="usage">
            <div><dt>{t('settings.disk.telegram')}</dt><dd>{usage ? (usage.tdlib_bytes == null ? t('settings.disk.na') : size(usage.tdlib_bytes)) : '—'}</dd></div>
          </dl>
          <div className="settings-row">
            <span className="hint">{t('settings.disk.hint')}</span>
            <button className="action" disabled={!!busy || !open} onClick={() => void live.send({ command: 'free_space' })}>{t('settings.disk.free')}</button>
          </div>
        </section>
      </>;
      case 'sync': {
        const vault = (snapshot?.selection ?? snapshot?.saved_selection)?.vault_id;
        return open && vault ? <SyncSettings key={vault} live={live} vault={vault} /> : null;
      }
      case 'archive': return <>
        {open && <SpaceCard live={live} />}
        {open && <ExportCard live={live} busy={!!busy} />}
        {encryptedVault && <ArchivePasswordCard key={encryptedVault} vault={encryptedVault} live={live} busy={busy} />}
        <CheckpointCard live={live} busy={busy} open={open} />
        <section className="settings-card">
          <div className="settings-switch-head">
            <h2 id="purge-remote-title"><Trash2 aria-hidden="true" />{t('settings.purge.title')}</h2>
            <span className="settings-switch-state">{remote ? t('settings.on') : t('settings.off')}</span>
            <button type="button" role="switch" className="switch" aria-checked={remote} aria-labelledby="purge-remote-title"
              onClick={() => { setPurgeRemote(!remote); setRemote(!remote); }}><span /></button>
          </div>
          <p className="hint">{t('settings.purge.hint')}</p>
          <p className="hint">{t('settings.sections.pcPreference')}</p>
        </section>
      </>;
      case 'account': return <>
        <section className="settings-card">
          <h2><UserRound aria-hidden="true" />{t('settings.account.signedIn')}</h2>
          <p className="hint">{t('settings.account.sessionHint')}</p>
        </section>
        <section className="settings-card">
          <h2><KeyRound aria-hidden="true" />{t('settings.account.apiTitle')}</h2>
          <div className="settings-row">
            {/* The api_id is passed as text: an identifier, not a quantity to group. */}
            <span className="hint">{api?.source === 'development' ? t('settings.account.apiDevelopment')
              : api?.apiId ? t('settings.account.apiSaved', { id: String(api.apiId) }) : t('settings.account.apiSavedPlain')}</span>
            {api?.source === 'saved' && (confirmCredentials
              ? <button className="action danger" disabled={!!busy} onClick={() => { setConfirmCredentials(false); changeCredentials(); }}><LogOut aria-hidden="true" />{t('settings.account.signOutAndChange')}</button>
              : <button className="action" disabled={!!busy} onClick={() => setConfirmCredentials(true)}>{t('settings.account.changeApi')}</button>)}
          </div>
          {confirmCredentials && <p className="hint">{t('settings.account.changeApiHint')}</p>}
        </section>
        <ProxyCard live={live} />
        <ReadSavedCard live={live} />
        <ReadChatsCard live={live} />
        {/* Signing out stays last, apart from the rest. */}
        <section className="settings-card">
          <h2><LogOut aria-hidden="true" />{t('settings.account.logout')}</h2>
          <div className="settings-row">
            <span className="hint">{t('settings.account.signOutText')}</span>
            {confirmLogout
              ? <button className="action danger" onClick={() => { setConfirmLogout(false); void live.send({ command: 'logout' }); }}>{t('settings.account.confirmLogout')}</button>
              : <button className="action primary" disabled={!!busy} onClick={() => setConfirmLogout(true)}>{t('settings.account.signOut')}</button>}
          </div>
        </section>
      </>;
      case 'maintenance': return open ? <MaintenanceCards live={live} busy={busy} open={open} /> : null;
      case 'about': return <>
        <UpdatesCard />
        <AboutCard />
      </>;
    }
  }

  return <div className="settings">
    <header className="settings-header">
      <button className="icon-button" aria-label={t('settings.back')} onClick={back}><ArrowLeft aria-hidden="true" /></button>
      <h1>{t('settings.title')}</h1>
      {/* The same indicator as the sidebar, following the connection. */}
      <div className="mode-indicator settings-state" data-connection={snapshot?.connection}><span />{connectionLabel(live)}</div>
    </header>

    <div className="settings-body">
      <nav className="settings-nav" aria-label={t('settings.sections.label')}>
        <div role="tablist" aria-orientation="vertical" aria-label={t('settings.sections.label')}>
          {SECTIONS.map(({ id, Icon }, index) => <button key={id} ref={(element) => { tabs.current[index] = element; }}
            role="tab" id={`settings-tab-${id}`} aria-selected={section === id} aria-controls="settings-panel"
            tabIndex={section === id ? 0 : -1} onClick={() => setSection(id)}
            onKeyDown={(event) => { if (moveTab(event.key, index)) event.preventDefault(); }}>
            <Icon aria-hidden="true" />{t(`settings.sections.${id}`)}
          </button>)}
        </div>
      </nav>
      <div className="settings-content" role="tabpanel" id="settings-panel" aria-labelledby={`settings-tab-${section}`} tabIndex={0}>
        <div className="settings-page" key={section}>
          <h2 className="settings-section-title">{t(`settings.sections.${section}`)}</h2>
          {scope[section] && <p className="hint settings-scope">{scope[section]}</p>}
          {content()}
        </div>
      </div>
    </div>

    {/* Other work (cache cleanup, logout) and notices stay a short toast. */}
    <div className="toasts">
      {live.downloadNotice && <NoticeToast {...live.downloadNotice} close={live.dismissDownloadNotice} />}
      {(busy && busy !== 'offline' && busy !== 'create_checkpoint' && busy !== 'change_archive_password' && !isLightRead(busy) && !tools.some((tool) => tool.command === busy)) || live.notice ? <div className="toast" role="status" aria-live="polite">
        <span>{live.notice ?? t('settings.running', { title: commandLabel(busy!) })}</span>
      </div> : null}
    </div>
  </div>;
}
