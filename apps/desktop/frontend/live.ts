import type { SavedImport } from './importProgress';
import type { ReadingImport } from './reading';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { submitDownloadBatches } from './downloadBatches';
import { readFinishedPoll } from './finishedPoll';
import { readAutoCheck, worthTelling, type AutoCheckDays, type CheckState } from './archiveChecks';
import { useNotices, type Notices } from './notices';
import type { Rebuild } from './rebuildProgress';
import type { Queued } from './forkQueue';
import { t } from './i18n';
import { errorText, isUserError, toUserError, type UserError } from './i18n/errors';
import { en } from './i18n/locales/en';
import { onPreviews, previews } from './previews';
import { autoSaved, onReadSaved, readChats, readSaved, readSavedCommand } from './readSaved';
import { batches, named, ownFolders, type NameWords, type SavedFile } from './savedFiles';

export type Channel = { chat_id: number; vault_id: string };
export type Snapshot = {
  state: string; generation: number; code_delivery: string | null;
  /** The link to show as a QR code, while one waits to be scanned (#144). */
  qr?: string | null;
  account_verified: boolean;
  selection: Channel | null; saved_selection: Channel | null; write_authorized: boolean;
  vault_open: boolean; vault_encrypted?: boolean; busy: string | null;
  /** A checkpoint asked for is being published; other commands go on. */
  checkpointing?: boolean;
  /** The archive check going on (#124). */
  check?: CheckState | null;
  /** Files of the Saved Messages being brought in, until all are. */
  saved?: SavedImport | null;
  /** Uploads whose files are still being read (#139). */
  reading?: ReadingImport[];
  /** The newest of the files that came by themselves and have no name yet. */
  saved_new?: number | null;
  connection: string; pending_operations: number | null; interrupted_jobs: number | null;
  pending_downloads?: number | null;
  /** The open copy lost a fork and must realign (STORAGE-03): its queued operations by kind. */
  fork?: Queued | null;
  /** A download or open running in the background; other commands stay available. */
  task: string | null;
};
export type Transfer = {
  direction: 'upload' | 'download'; done: number; total: number; files: number;
  /** A file in parts goes up, but nothing moves: a part is being checked or prepared. */
  waiting?: boolean;
};
export type Status = {
  running: boolean; snapshot: Snapshot | null; problem: UserError | null;
  /** No usable API credentials: the setup asks for them. */
  needsCredentials: boolean;
  /** Signed in, then ended by itself, as from the phone: another is to begin. */
  ended?: boolean;
  newProfile: boolean; transfer: Transfer | null;
  /** A catalog rebuild from the channel in progress (UI-03). */
  rebuild?: Rebuild | null;
};
export type Finished = { id: number; command: string; ok: boolean; result: unknown; error: UserError | null };
export type Command = { command: string; [field: string]: unknown };
/** Files dropped from the system shell; x and y are physical pixels. */
export type Dropped = { paths: string[]; x: number; y: number };
type LiveView = {
  status: Status; finished: (Finished & { sequence: number })[];
  finishedThrough: number; finishedGap: boolean;
  catalogGeneration: number; drops: Dropped[]; hover: [number, number] | null;
};
type Reply = { accepted: number | null; busy: boolean; closed: boolean };

/** The short name of a command in the current language; an unknown one keeps its code. */
export function commandLabel(command: string): string {
  return command in en.labels ? t(`labels.${command as keyof typeof en.labels}`) : command;
}

export type Live = {
  status: Status | null;
  results: Finished[];
  /** Absent only in previews, where the page keeps its own. */
  notices?: Notices;
  /** The latest successful result of each command, kept however many others arrive. */
  lastOk: Readonly<Record<string, Finished>>;
  /** Grows every time the open catalog changed; views reload on change. */
  catalogGeneration: number;
  resultsGap?: number;
  notice: string | null;
  start: () => void;
  /** live_start has not answered yet (on Linux it may wait for the keyring). */
  startPending: boolean;
  /** Resolves true when queued and optionally reports the backend command ID. */
  send: (command: Command, onAccepted?: (id: number) => void) => Promise<boolean>;
  queueDownloads?: (vault: string, nodes: string[], destination: string | null) => Promise<void>;
  /** Queues a version of a file (#115); `label` goes in its name. */
  queueVersion?: (vault: string, node: string, version: string, label: string, destination: string | null) => Promise<void>;
  downloadNotice?: { message: string; failed: boolean; error?: UserError };
  /** Says something in the same place as the outcome of a queued download;
   * a failure (one with `error` is) stays until closed. */
  notify?: (message: string, error?: UserError, failed?: boolean) => void;
  dismissDownloadNotice?: () => void;
  /** Where files from the system hover, in CSS pixels; null when none. */
  hover: { x: number; y: number } | null;
  /** Registers the receiver of dropped files (one at a time). */
  onDrop: (handler: ((drop: Dropped) => void) | null) => void;
};

function message(reason: unknown) {
  return errorText(toUserError(reason));
}

/** The archive open now, if any. */
export function openVault(status: Status | null): string | null {
  const snapshot = status?.snapshot;
  return snapshot?.vault_open ? (snapshot.selection ?? snapshot.saved_selection)?.vault_id ?? null : null;
}

/** What a file of the Saved Messages without a name is called. */
export function savedWords(): NameWords {
  return { document: t('saved.words.document'), photo: t('saved.words.photo'), video: t('saved.words.video'), audio: t('saved.words.audio'), voice: t('saved.words.voice') };
}

/** One poller for the whole window: the session belongs to the app, not to a view. */
export function useLive(): Live {
  const [status, setStatus] = useState<Status | null>(null);
  const [results, setResults] = useState<Finished[]>([]);
  const [lastOk, setLastOk] = useState<Readonly<Record<string, Finished>>>({});
  const [catalogGeneration, setGeneration] = useState(0);
  const [resultsGap, setResultsGap] = useState<number>();
  const [notice, setNotice] = useState<string | null>(null);
  const [downloadNotice, setDownloadNotice] = useState<Live['downloadNotice']>();
  const dismissDownloadNotice = useCallback(() => setDownloadNotice(undefined), []);
  // live_start can wait for the system keyring on Linux.
  const [startPending, setStartPending] = useState(false);
  const finishedThrough = useRef<number | null>(null);
  const backendGeneration = useRef(0);
  const [hover, setHover] = useState<{ x: number; y: number } | null>(null);
  const dropHandler = useRef<((drop: Dropped) => void) | null>(null);

  const absorb = useCallback((view: LiveView) => {
    setStatus(view.status);
    const { finished, through, gap } = readFinishedPoll(finishedThrough.current, view);
    if (finished.length > 0) {
      // Periodic reads (the Transfers page) must not push other results out.
      const shown = finished.filter((item) => !['transfers', 'exports', 'auto_checkpoint', 'checkpoint_status', 'check_status', 'stop_check', 'auto_check', 'saved_status', 'new_saved'].includes(item.command)
        // Settings shows how a check went; elsewhere only what an automatic one found.
        && !(item.ok && (['read_saved', 'read_chats', 'list_chats', 'saved_files', 'start_saved', 'pause_saved', 'start_check'].includes(item.command) || (item.command === 'archive_check_done' && !worthTelling(item.result)))));
      if (shown.length > 0) setResults((previous) => [...shown.slice().reverse(), ...previous].slice(0, 64));
      const ok = finished.filter((item) => item.ok);
      if (ok.length > 0) setLastOk((previous) => Object.assign({}, previous, ...ok.map((item) => ({ [item.command]: item }))));
    }
    if (gap) setResultsGap(through);
    if (gap || backendGeneration.current !== view.catalogGeneration) {
      backendGeneration.current = view.catalogGeneration;
      setGeneration((generation) => generation + 1);
    }
    finishedThrough.current = through;
    // The shell reports physical pixels; the page works in CSS pixels.
    const scale = window.devicePixelRatio || 1;
    setHover(view.hover ? { x: view.hover[0] / scale, y: view.hover[1] / scale } : null);
    for (const drop of view.drops) dropHandler.current?.({ paths: drop.paths, x: drop.x / scale, y: drop.y / scale });
  }, []);

  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const view = await invoke<LiveView>('live_poll', { after: finishedThrough.current });
        if (active) absorb(view);
      } catch {
        // The next poll sends the same acknowledgment if the reply was lost.
      } finally {
        if (active) timer = window.setTimeout(poll, 250);
      }
    };
    void poll();
    return () => { active = false; window.clearInterval(timer); };
  }, [absorb]);

  const start = useCallback(() => {
    setNotice(null);
    setStartPending(true);
    void invoke('live_start').catch((reason: unknown) => setNotice(message(reason)))
      .finally(() => setStartPending(false));
  }, []);

  const send = useCallback(async (command: Command, onAccepted?: (id: number) => void) => {
    setNotice(null);
    let reply: Reply;
    try {
      reply = await invoke<Reply>('live_submit', { command });
    } catch (reason) {
      setNotice(message(reason));
      return false;
    }
    if (reply.busy) setNotice(t('toast.busy'));
    else if (reply.closed) setNotice(t('toast.sessionInactive'));
    if (reply.accepted === null) return false;
    onAccepted?.(reply.accepted);
    return true;
  }, []);

  const queue = useCallback(async (nodes: string[], command: (batch: string[]) => Command) => {
    dismissDownloadNotice();
    const result = await submitDownloadBatches(nodes, async (batch) => {
      try {
        return await invoke<{ queued: number }>('live_queue_download_batch', { command: command(batch) });
      } catch (reason) {
        const error = toUserError(reason);
        return { error, unconfirmed: !isUserError(reason) || error.code === 'session_stopped' };
      }
    });
    const count = t('toast.downloadsQueuedCount', { count: result.queued });
    const detail = result.error && t(result.unconfirmed ? 'toast.downloadQueueUnknown' : 'toast.downloadQueueStopped', {
      error: errorText(result.error),
    });
    setDownloadNotice({ message: detail ? `${count} ${detail}` : count, failed: !!result.error });
  }, [dismissDownloadNotice]);
  const queueDownloads = useCallback((vault: string, nodes: string[], destination: string | null) =>
    queue(nodes, (batch) => ({ command: 'queue_downloads', vault_id: vault, destination, nodes: batch })), [queue]);
  const queueVersion = useCallback((vault: string, node: string, version: string, label: string, destination: string | null) =>
    queue([node], () => ({ command: 'download_version', vault_id: vault, node, version, label, destination })), [queue]);
  // A failure stays until it is closed, whatever is said after it.
  const notify = useCallback((text: string, error?: UserError, failed = !!error) => setDownloadNotice((previous) => (previous?.failed
    ? { message: previous.message === text ? text : `${previous.message} ${text}`, failed: true, error: error ?? previous.error } : { message: text, failed, error })), []);

  useEffect(() => {
    if (!downloadNotice || downloadNotice.failed) return;
    const timer = window.setTimeout(dismissDownloadNotice, 5000);
    return () => window.clearTimeout(timer);
  }, [downloadNotice, dismissDownloadNotice]);

  const onDrop = useCallback((handler: ((drop: Dropped) => void) | null) => { dropHandler.current = handler; }, []);

  // Uploads carry no small picture (#121) until told the setting.
  const previewsOn = useSyncExternalStore(onPreviews, () => previews().on);
  useEffect(() => { void invoke('set_previews', { on: previewsOn }).catch(() => undefined); }, [previewsOn]);

  // The driver makes no automatic checkpoint or check until told the
  // settings: tell it each time an archive opens.
  const vaultOpen = !!status?.snapshot?.vault_open;
  useEffect(() => {
    if (!vaultOpen) return;
    void send(autoCheckpointCommand());
    void send(autoCheckCommand());
  }, [vaultOpen, send]);

  // The driver reads nothing of the Saved Messages or of a chat until told that it may:
  // told at each session, before an archive opens, and at every change.
  const session = !!status?.running && !!status.snapshot;
  const savedOn = useSyncExternalStore(onReadSaved, readSaved);
  const savedAuto = useSyncExternalStore(onReadSaved, autoSaved);
  useEffect(() => {
    if (session) void send(readSavedCommand(savedOn, savedAuto));
  }, [session, vaultOpen, savedOn, savedAuto, send]);
  const chatsOn = useSyncExternalStore(onReadSaved, readChats);
  useEffect(() => {
    if (session) void send({ command: 'read_chats', on: chatsOn });
  }, [session, vaultOpen, chatsOn, send]);
  useNewSaved(status, lastOk.new_saved, send);

  const notices = useNotices(openVault(status), results);

  return {
    status, results, notices, lastOk, catalogGeneration, resultsGap, notice, start, startPending, send, queueDownloads, queueVersion,
    downloadNotice, notify, dismissDownloadNotice, hover, onDrop,
  };
}

/** After this the new files that could not be named are tried again. */
const NAME_AGAIN = 10 * 60_000;

/** Names the files that came by themselves, for the driver to import them. */
function useNewSaved(status: Status | null, found: Finished | undefined, send: Live['send']) {
  const vault = openVault(status);
  const newest = status?.snapshot?.connection === 'Ready' ? status.snapshot.saved_new ?? null : null;
  const [again, setAgain] = useState(0);
  useEffect(() => {
    if (!vault || newest === null) return;
    let timer = window.setTimeout(() => setAgain((times) => times + 1), NAME_AGAIN);
    void send({ command: 'new_saved', vault_id: vault }).then((sent) => {
      if (sent) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => setAgain((times) => times + 1), 5000);
    });
    return () => window.clearTimeout(timer);
  }, [vault, newest, again, send]);
  useEffect(() => {
    if (!found) return;
    const { vault_id, files } = found.result as { vault_id: string; files: SavedFile[] };
    void (async () => {
      for (const list of batches(named(files, savedWords()))) {
        if (!await send({ command: 'start_saved', vault_id, own: ownFolders(t('commands.pickSaved')), auto: true, files: list })) return;
      }
    })();
  }, [found, send]);
}

const DOWNLOAD_DIR = 'gramvault.downloadDir';

/** Folder chosen in Settings for downloads; null means the system Downloads. */
export function downloadDir(): string | null {
  try { return window.localStorage.getItem(DOWNLOAD_DIR) || null; } catch { return null; }
}

export function setDownloadDir(path: string | null) {
  try {
    if (path) window.localStorage.setItem(DOWNLOAD_DIR, path);
    else window.localStorage.removeItem(DOWNLOAD_DIR);
  } catch { /* settings stay at the default */ }
}

const PURGE_REMOTE = 'gramvault.purgeRemote';

/**
 * Whether the trash offers permanent deletion, which also deletes the files
 * from the Telegram channel. Off by default: the trash keeps everything
 * restorable.
 */
export function purgeRemote(): boolean {
  try { return window.localStorage.getItem(PURGE_REMOTE) === 'on'; } catch { return false; }
}

export function setPurgeRemote(on: boolean) {
  try {
    if (on) window.localStorage.setItem(PURGE_REMOTE, 'on');
    else window.localStorage.removeItem(PURGE_REMOTE);
  } catch { /* stays off */ }
}

const AUTO_CHECKPOINT = 'gramvault.autoCheckpoint';
/** The frequencies offered by the slider in Settings, in changes. */
export const CHECKPOINT_STEPS = [100, 200, 500, 1000, 2000] as const;
/** `prune` (#65): delete superseded checkpoints from the channel; off by default. */
export type AutoCheckpointSetting = { on: boolean; every: number; prune?: boolean };

/**
 * Automatic checkpoints: on, every 500 changes by default. The frequency is
 * kept when they are turned off, so turning them on again restores it.
 */
export function autoCheckpoint(): AutoCheckpointSetting {
  try {
    const saved = JSON.parse(window.localStorage.getItem(AUTO_CHECKPOINT) ?? 'null') as AutoCheckpointSetting | null;
    if (saved && typeof saved.on === 'boolean' && (CHECKPOINT_STEPS as readonly number[]).includes(saved.every)) {
      return { on: saved.on, every: saved.every, prune: saved.prune === true };
    }
  } catch { /* the default below */ }
  return { on: true, every: 500, prune: false };
}

export function setAutoCheckpoint(setting: AutoCheckpointSetting) {
  try { window.localStorage.setItem(AUTO_CHECKPOINT, JSON.stringify(setting)); } catch { /* stays at the default */ }
}

/** The command telling the driver the setting (0 turns checkpoints off). */
export function autoCheckpointCommand(setting: AutoCheckpointSetting = autoCheckpoint()): Command {
  return { command: 'auto_checkpoint', every: setting.on ? setting.every : 0, prune: setting.prune === true };
}

const AUTO_CHECK = 'gramvault.autoCheck';

/** Days between two automatic quick checks (#124); 0, the default, is never. */
export function autoCheck(): AutoCheckDays {
  try { return readAutoCheck(window.localStorage.getItem(AUTO_CHECK)); } catch { return 0; }
}

export function setAutoCheck(days: AutoCheckDays) {
  try { window.localStorage.setItem(AUTO_CHECK, String(days)); } catch { /* stays off */ }
}

export function autoCheckCommand(days: AutoCheckDays = autoCheck()): Command {
  return { command: 'auto_check', days };
}

/**
 * Opening a file saves it in the same folder as Scarica (reusing a copy
 * already there and intact) and opens it from there.
 */
export function openCommand(node: string): Command {
  const destination = downloadDir();
  return destination ? { command: 'open_file', node, destination } : { command: 'open_file', node };
}

/** TDLib has no usable connection: edits are refused until it returns. */
export function offline(live: Live | undefined): boolean {
  const connection = live?.status?.snapshot?.connection;
  return connection === 'WaitingForNetwork' || connection === 'Connecting';
}

/** Short reads that never change anything: they do not grey out commands. */
const lightReads = new Set(['open_stream', 'close_stream', 'open_pictures', 'open_chat_photos', 'list_channels', 'cache_usage', 'vault_status', 'transfers', 'exports', 'auto_checkpoint', 'checkpoint_status', 'storage_space', 'check_status', 'start_check', 'stop_check', 'auto_check', 'read_saved', 'read_chats', 'list_chats', 'saved_files', 'saved_status', 'new_saved', 'start_saved', 'pause_saved', 'cancel_saved']);

/** Short reads and settings that never deserve a progress notice. */
export function isLightRead(command: string): boolean {
  return lightReads.has(command);
}

/**
 * The command that keeps edits from starting, if any: the one running, or
 * 'offline' without a connection. Short reads are not counted.
 */
export function blocking(live: Live | undefined): string | null {
  const running = live?.status?.snapshot?.busy ?? null;
  if (running && !lightReads.has(running)) return running;
  return offline(live) ? 'offline' : null;
}

/** The connection as the user sees it, from TDLib's state. */
export function connectionLabel(live: Live | undefined): string {
  switch (live?.status?.snapshot?.connection) {
    case 'Ready': return t('connection.ready');
    case 'Updating': return t('connection.updating');
    case 'Connecting': return t('connection.connecting');
    case 'WaitingForNetwork': return t('connection.noNetwork');
    default: return t('connection.unknown');
  }
}

/** True when this vault is open in the session and can be edited now. */
export function editable(live: Live | undefined, vault: string): boolean {
  const snapshot = live?.status?.snapshot;
  // A connection change clears the selection until the driver checks the
  // bootstrap again; the open vault stays the saved one meanwhile.
  return !!snapshot?.vault_open && (snapshot.selection ?? snapshot.saved_selection)?.vault_id === vault;
}
