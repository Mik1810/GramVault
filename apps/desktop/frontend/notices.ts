import { useCallback, useRef, useState } from 'react';
import type { Finished } from './live';
import { nextScope, type Scope } from './toastScope';

/** What the notices remember: the archive they are about and which were closed. */
export type Notices = { scope: Scope; closed: readonly Finished[]; close: (item: Finished) => void };

/**
 * Kept by the window, not by the page that shows the notices: an outcome that
 * arrives while Settings is open is shown on return, and a notice already
 * closed does not come back.
 */
export function useNotices(vault: string | null, results: readonly Finished[]): Notices {
  const scope = useRef<Scope | null>(null);
  scope.current = nextScope(scope.current, vault, results);
  const [closed, setClosed] = useState<readonly Finished[]>([]);
  // As many as the results kept: an older one cannot be shown again.
  const close = useCallback((item: Finished) => setClosed((previous) => [item, ...previous].slice(0, 64)), []);
  return { scope: scope.current, closed, close };
}
