import { invoke } from '@tauri-apps/api/core';
import { Download, History, Loader2, RotateCcw } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { size } from './Explorer';
import { dateFormat, t } from './i18n';
import { ErrorMessage, toUserError, type UserError } from './i18n/errors';
import { chosenVersion, firstChoice, needsSeconds, restorable, versionNote, versionStamp, type FileVersion, type FileVersions } from './versions';

const minute = dateFormat({ dateStyle: 'medium', timeStyle: 'short' });
const second = dateFormat({ dateStyle: 'medium', timeStyle: 'medium' });

/**
 * The versions of a file (#115): pick one, then restore it or save a copy.
 * Restoring asks first and adds a version, so nothing is lost. The list is
 * read again whenever the catalog changes while the dialog is open.
 */
export function VersionsDialog({ source, node, name, generation, blocked, close, download, restored }: {
  source: { account: string; vault: string };
  node: string;
  name: string;
  /** Grows every time the open catalog changed. */
  generation: number;
  /** Another command keeps new ones from starting. */
  blocked: boolean;
  close: () => void;
  /** `label` goes in the file name; null for the current version. */
  download: (version: string, label: string | null) => void;
  restored: (date: string) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const rows = useRef<HTMLUListElement>(null);
  const [list, setList] = useState<FileVersions | null>(null);
  const [error, setError] = useState<UserError | null>(null);
  const [picked, setPicked] = useState<string | null>(null);
  // The version and the revision the question was asked about: a file that
  // changes meanwhile is refused, never restored over.
  const [asking, setAsking] = useState<{ item: FileVersion; seen: number } | null>(null);
  const [failure, setFailure] = useState<UserError | null>(null);
  const [working, setWorking] = useState(false);
  const { account, vault } = source;

  useLayoutEffect(() => {
    const element = dialog.current!;
    const opener = document.activeElement;
    element.showModal();
    return () => {
      element.close();
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, []);

  useEffect(() => {
    let active = true;
    void invoke<FileVersions>('catalog_versions', { account, vault, node }).then((read) => {
      if (!active) return;
      setList(read);
      // Chosen once: a version added later never moves the highlight.
      setPicked((previous) => previous ?? firstChoice(read.versions));
      setError(null);
    }, (reason: unknown) => { if (active) setError(toUserError(reason)); });
    return () => { active = false; };
  }, [account, vault, node, generation]);

  const versions = list?.versions ?? [];
  const when = (item: FileVersion) => (needsSeconds(versions, item) ? second : minute).format(new Date(item.added_at));
  // The question goes away with what it was asked about.
  const question = asking && (working || (list?.revision === asking.seen
    && restorable(versions.find((item) => item.version === asking.item.version)))) ? asking : null;
  const chosen = question ? versions.find((item) => item.version === question.item.version) : chosenVersion(versions, picked);

  // The question took the focus: back to the list when it goes away.
  const asked = useRef(false);
  useEffect(() => {
    if (asked.current && !question) {
      const row = (state: string) => rows.current?.querySelector<HTMLInputElement>(`input${state}`);
      (row(':checked') ?? row(':not(:disabled)'))?.focus();
    }
    asked.current = !!question;
  }, [question]);

  function leave() {
    if (working) return;
    if (question) setAsking(null);
    else close();
  }

  async function restore({ item, seen }: { item: FileVersion; seen: number }) {
    setWorking(true);
    setFailure(null);
    try {
      await invoke('restore_version', { node, version: item.version, seen });
      restored(when(item));
      close();
    } catch (reason) {
      setFailure(toUserError(reason));
      setAsking(null);
      setWorking(false);
    }
  }

  return <dialog ref={dialog} className="dialog-backdrop archive-dialog-shell" aria-labelledby="versions-title"
    // A second Escape would close the dialog whatever onCancel says.
    onKeyDown={(event) => { if (working && event.key === 'Escape') event.preventDefault(); }}
    onCancel={(event) => { event.preventDefault(); leave(); }}
    onPointerDown={(event) => { if (event.target === event.currentTarget && !question) leave(); }}>
    <div className="dialog versions-dialog">
      <h2 id="versions-title"><History aria-hidden="true" /><span title={name}>{t('versions.of', { name })}</span></h2>
      {error ? <ErrorMessage error={error} /> : !list
        ? <p className="hint versions-reading" role="status"><Loader2 className="spinning" aria-hidden="true" />{t('versions.reading')}</p>
        : <ul ref={rows} className="versions-list">{versions.map((item) => {
          const note = versionNote(item);
          return <li key={item.version}>
            <label data-on={chosen?.version === item.version ? '' : undefined} data-off={item.usable ? undefined : ''}>
              <input type="radio" name="version" checked={chosen?.version === item.version} disabled={!item.usable || !!question}
                onChange={() => { setPicked(item.version); setFailure(null); }} />
              <span className="versions-date">{when(item)}</span>
              {note && <span className={note === 'current' ? 'versions-current' : 'hint'}>{t(`versions.${note}`)}</span>}
              <span className="hint">{size(String(item.size))}</span>
            </label>
          </li>;
        })}</ul>}
      {!error && versions.length === 1 && <p className="hint">{t('versions.only')}</p>}
      {failure && <ErrorMessage error={failure} />}
      {question ? <div className="versions-ask" role="group" aria-labelledby="versions-ask">
        <strong id="versions-ask">{t('versions.ask', { date: when(question.item) })}</strong>
        <p className="hint">{t('versions.askText')}</p>
        <div className="dialog-actions">
          <button type="button" className="action" autoFocus disabled={working} onClick={() => setAsking(null)}>{t('common.cancel')}</button>
          <button type="button" className="action primary" disabled={working || blocked} onClick={() => void restore(question)}>{t('versions.restore')}</button>
        </div>
      </div> : <div className="dialog-actions">
        <button type="button" className="action" onClick={close}>{t('common.close')}</button>
        <button type="button" className="action" disabled={!!error || !chosen || blocked} onClick={() => {
          download(chosen!.version, chosen!.current ? null : t('versions.fileLabel', { date: versionStamp(chosen!.added_at, needsSeconds(versions, chosen!)) }));
          close();
        }}><Download aria-hidden="true" />{t('explorer.download')}</button>
        <button type="button" className="action primary" disabled={!!error || !restorable(chosen) || blocked}
          onClick={() => { setFailure(null); setAsking({ item: chosen!, seen: list!.revision }); }}><RotateCcw aria-hidden="true" />{t('versions.restore')}</button>
      </div>}
    </div>
  </dialog>;
}
