/**
 * A folder: a sheet shows when something is inside, a bookmark marks the
 * folder of the Saved Messages. The colours are in styles.css.
 */
export function FolderIcon({ className, saved = false, empty = false }: { className?: string; saved?: boolean; empty?: boolean }) {
  // Closed when empty: the front comes further up.
  const front = empty ? 8.5 : 9.7;
  return <svg className={`folder-icon ${className ?? ''}`} data-saved={saved || undefined} viewBox="0 0 24 24" width="24" height="24" aria-hidden="true">
    <path className="folder-back" d="M2 6a2 2 0 0 1 2-2h4.2a2 2 0 0 1 1.5.7L11 6.2h9a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z" />
    {!empty && <rect className="folder-sheet" x="4.5" y="7.2" width="15" height="8" rx="1" />}
    <rect className="folder-front" x="2" y={front} width="20" height={20 - front} rx="2" />
    {saved && <path className="folder-mark" d={`M13.6 ${front}h4.6v7.1l-2.3-1.8-2.3 1.8Z`} />}
  </svg>;
}
