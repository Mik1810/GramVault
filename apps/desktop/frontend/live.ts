import { invoke, isTauri } from '@tauri-apps/api/core';
import { useCallback, useEffect, useRef, useState } from 'react';

export type Channel = { chat_id: number; vault_id: string };
export type Snapshot = {
  state: string; generation: number; code_delivery: string | null; account_verified: boolean;
  selection: Channel | null; saved_selection: Channel | null; write_authorized: boolean;
  vault_open: boolean; busy: string | null;
  connection: string; pending_operations: number | null; interrupted_jobs: number | null;
  /** A download or open running in the background; other commands stay available. */
  task: string | null;
};
export type Transfer = { direction: 'upload' | 'download'; done: number; total: number; files: number };
export type Status = {
  running: boolean; snapshot: Snapshot | null; problem: string | null;
  /** No usable API credentials: the setup asks for them. */
  needsCredentials: boolean;
  newProfile: boolean; transfer: Transfer | null;
};
export type Finished = { id: number; command: string; ok: boolean; result: unknown; error: string | null };
export type Command = { command: string; [field: string]: unknown };
/** Files dropped from the system shell; x and y are physical pixels. */
export type Dropped = { paths: string[]; x: number; y: number };
type LiveView = { status: Status; finished: Finished[]; catalogGeneration: number; drops: Dropped[]; hover: [number, number] | null };
type Reply = { accepted: number | null; busy: boolean; closed: boolean };

export const labels: Record<string, string> = {
  answer: 'Accesso', list_channels: 'Elenco canali', select_channel: 'Scelta canale', open_vault: 'Apertura dell’archivio',
  adopt_vault: 'Presa in carico', vault_status: 'Stato dell’archivio', drain_uploads: 'Completamento degli invii',
  import_folder: 'Import', export_vault: 'Export', create_checkpoint: 'Checkpoint', auto_checkpoint_done: 'Checkpoint automatico',verify_restore: 'Verifica del ripristino',
  reconcile: 'Controllo del canale', import_paths: 'Caricamento', download_file: 'Download', start: 'Apertura dell’archivio', create_archive: 'Creazione dell’archivio', initialize_channel: 'Preparazione del canale',
  create_folder: 'Nuova cartella', rename: 'Rinomina', move: 'Spostamento', trash: 'Cestino', purge: 'Eliminazione definitiva',
  restore: 'Ripristino', retry_operation: 'Riprova', cancel_operation: 'Annullamento', open_file: 'Apertura', background_drain: 'Completamento automatico', startup_check: 'Controllo del canale', reconnect_check: 'Controllo del canale dopo la riconnessione', cache_usage: 'Spazio su disco', free_space: 'Pulizia della cache', close: 'Chiusura', logout: 'Uscita',
};

export type Live = {
  status: Status | null;
  results: Finished[];
  /** The latest successful result of each command, kept however many others arrive. */
  lastOk: Readonly<Record<string, Finished>>;
  /** Grows every time the open catalog changed; views reload on change. */
  catalogGeneration: number;
  notice: string | null;
  start: () => void;
  /** Resolves true when the command was queued. */
  send: (command: Command) => Promise<boolean>;
  /** Where files from the system hover, in CSS pixels; null when none. */
  hover: { x: number; y: number } | null;
  /** Registers the receiver of dropped files (one at a time). */
  onDrop: (handler: ((drop: Dropped) => void) | null) => void;
};

function message(reason: unknown, fallback: string) {
  return typeof reason === 'string' ? reason : fallback;
}

/** One poller for the whole window: the session belongs to the app, not to a view. */
export function useLive(): Live {
  const [status, setStatus] = useState<Status | null>(null);
  const [results, setResults] = useState<Finished[]>([]);
  const [lastOk, setLastOk] = useState<Readonly<Record<string, Finished>>>({});
  const [catalogGeneration, setGeneration] = useState(0);
  const [notice, setNotice] = useState<string | null>(null);
  const seen = useRef(false);
  const [hover, setHover] = useState<{ x: number; y: number } | null>(null);
  const dropHandler = useRef<((drop: Dropped) => void) | null>(null);

  const absorb = useCallback((view: LiveView) => {
    setStatus(view.status);
    if (view.finished.length > 0) {
      // Periodic reads (the Transfers page) must not push other results out.
      const shown = view.finished.filter((item) => !['transfers', 'auto_checkpoint', 'checkpoint_status'].includes(item.command));
      if (shown.length > 0) setResults((previous) => [...shown.slice().reverse(), ...previous].slice(0, 12));
      const ok = view.finished.filter((item) => item.ok);
      if (ok.length > 0) setLastOk((previous) => Object.assign({}, previous, ...ok.map((item) => ({ [item.command]: item }))));
    }
    setGeneration(view.catalogGeneration);
    // The shell reports physical pixels; the page works in CSS pixels.
    const scale = window.devicePixelRatio || 1;
    setHover(view.hover ? { x: view.hover[0] / scale, y: view.hover[1] / scale } : null);
    for (const drop of view.drops) dropHandler.current?.({ paths: drop.paths, x: drop.x / scale, y: drop.y / scale });
    seen.current = true;
  }, []);

  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    const poll = () => void invoke<LiveView>('live_poll').then((view) => { if (active) absorb(view); }, () => undefined);
    poll();
    const timer = window.setInterval(poll, 250);
    return () => { active = false; window.clearInterval(timer); };
  }, [absorb]);

  const start = useCallback(() => {
    setNotice(null);
    void invoke<LiveView>('live_start').then(absorb, (reason: unknown) => setNotice(message(reason, 'Avvio non riuscito.')));
  }, [absorb]);

  const send = useCallback(async (command: Command) => {
    setNotice(null);
    try {
      const reply = await invoke<Reply>('live_submit', { command });
      if (reply.busy) setNotice('GramVault sta ancora lavorando: riprova tra poco.');
      else if (reply.closed) setNotice('La sessione Telegram non è attiva.');
      return reply.accepted !== null;
    } catch (reason) {
      setNotice(message(reason, 'Richiesta non valida.'));
      return false;
    }
  }, []);

  const onDrop = useCallback((handler: ((drop: Dropped) => void) | null) => { dropHandler.current = handler; }, []);

  // The driver makes no automatic checkpoint until told the setting: tell
  // it each time an archive opens.
  const vaultOpen = !!status?.snapshot?.vault_open;
  useEffect(() => {
    if (vaultOpen) void send(autoCheckpointCommand());
  }, [vaultOpen, send]);

  return { status, results, lastOk, catalogGeneration, notice, start, send, hover, onDrop };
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
export type AutoCheckpointSetting = { on: boolean; every: number };

/**
 * Automatic checkpoints: on, every 500 changes by default. The frequency is
 * kept when they are turned off, so turning them on again restores it.
 */
export function autoCheckpoint(): AutoCheckpointSetting {
  try {
    const saved = JSON.parse(window.localStorage.getItem(AUTO_CHECKPOINT) ?? 'null') as AutoCheckpointSetting | null;
    if (saved && typeof saved.on === 'boolean' && (CHECKPOINT_STEPS as readonly number[]).includes(saved.every)) return saved;
  } catch { /* the default below */ }
  return { on: true, every: 500 };
}

export function setAutoCheckpoint(setting: AutoCheckpointSetting) {
  try { window.localStorage.setItem(AUTO_CHECKPOINT, JSON.stringify(setting)); } catch { /* stays at the default */ }
}

/** The command telling the driver the setting (0 turns checkpoints off). */
export function autoCheckpointCommand(setting: AutoCheckpointSetting = autoCheckpoint()): Command {
  return { command: 'auto_checkpoint', every: setting.on ? setting.every : 0 };
}

/** The download command, with the folder chosen in Settings if any. */
export function downloadCommand(node: string): Command {
  const destination = downloadDir();
  return destination ? { command: 'download_file', node, destination } : { command: 'download_file', node };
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
const lightReads = new Set(['list_channels', 'cache_usage', 'vault_status', 'transfers', 'auto_checkpoint', 'checkpoint_status']);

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
    case 'Ready': return 'Connesso';
    case 'Updating': return 'Sincronizzazione…';
    case 'Connecting': return 'Connessione in corso…';
    case 'WaitingForNetwork': return 'Rete assente';
    default: return 'Connessione…';
  }
}

/** True when this vault is open in the session and can be edited now. */
export function editable(live: Live | undefined, vault: string): boolean {
  const snapshot = live?.status?.snapshot;
  // A connection change clears the selection until the driver checks the
  // bootstrap again; the open vault stays the saved one meanwhile.
  return !!snapshot?.vault_open && (snapshot.selection ?? snapshot.saved_selection)?.vault_id === vault;
}
