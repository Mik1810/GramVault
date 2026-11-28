import { invoke, isTauri } from '@tauri-apps/api/core';
import { useCallback, useEffect, useRef, useState } from 'react';

export type Channel = { chat_id: number; vault_id: string };
export type Snapshot = {
  state: string; generation: number; code_delivery: string | null; account_verified: boolean;
  selection: Channel | null; saved_selection: Channel | null; write_authorized: boolean;
  vault_open: boolean; busy: string | null;
  connection: string; pending_operations: number | null; interrupted_jobs: number | null;
};
export type Status = { running: boolean; snapshot: Snapshot | null; problem: string | null; newProfile: boolean };
export type Finished = { id: number; command: string; ok: boolean; result: unknown; error: string | null };
export type Command = { command: string; [field: string]: unknown };
type LiveView = { status: Status; finished: Finished[]; catalogGeneration: number };
type Reply = { accepted: number | null; busy: boolean; closed: boolean };

export const labels: Record<string, string> = {
  answer: 'Accesso', list_channels: 'Elenco canali', select_channel: 'Scelta canale', open_vault: 'Apertura vault',
  adopt_vault: 'Presa in carico', vault_status: 'Stato del vault', drain_uploads: 'Completamento upload',
  import_folder: 'Import', export_vault: 'Export', create_checkpoint: 'Checkpoint', verify_restore: 'Verifica restore',
  reconcile: 'Riconciliazione', create_folder: 'Nuova cartella', rename: 'Rinomina', move: 'Spostamento', trash: 'Cestino',
  restore: 'Ripristino', open_file: 'Apertura', background_drain: 'Completamento automatico', close: 'Chiusura', logout: 'Uscita',
};

export type Live = {
  status: Status | null;
  results: Finished[];
  /** Grows every time the open catalog changed; views reload on change. */
  catalogGeneration: number;
  notice: string | null;
  start: () => void;
  /** Resolves true when the command was queued. */
  send: (command: Command) => Promise<boolean>;
};

function message(reason: unknown, fallback: string) {
  return typeof reason === 'string' ? reason : fallback;
}

/** One poller for the whole window: the session belongs to the app, not to a view. */
export function useLive(): Live {
  const [status, setStatus] = useState<Status | null>(null);
  const [results, setResults] = useState<Finished[]>([]);
  const [catalogGeneration, setGeneration] = useState(0);
  const [notice, setNotice] = useState<string | null>(null);
  const seen = useRef(false);

  const absorb = useCallback((view: LiveView) => {
    setStatus(view.status);
    if (view.finished.length > 0) setResults((previous) => [...view.finished.slice().reverse(), ...previous].slice(0, 12));
    setGeneration(view.catalogGeneration);
    seen.current = true;
  }, []);

  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    const poll = () => void invoke<LiveView>('live_poll').then((view) => { if (active) absorb(view); }, () => undefined);
    poll();
    const timer = window.setInterval(poll, 500);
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

  return { status, results, catalogGeneration, notice, start, send };
}

/** TDLib has no usable connection: edits are refused until it returns. */
export function offline(live: Live | undefined): boolean {
  const connection = live?.status?.snapshot?.connection;
  return connection === 'WaitingForNetwork' || connection === 'Connecting';
}

/** True when this vault is open in the session and can be edited now. */
export function editable(live: Live | undefined, vault: string): boolean {
  const snapshot = live?.status?.snapshot;
  return !!snapshot?.vault_open && snapshot.selection?.vault_id === vault;
}
