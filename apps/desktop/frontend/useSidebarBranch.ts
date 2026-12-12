import { useEffect, useRef, useState } from 'react';
import { isUserError } from './i18n/errors';
import { quietReload, readSidebarPages, type LoadedFolders, type ReadFolderPage } from './sidebarPages';

type CachedFolders = {
  read: ReadFolderPage;
  generation: number;
  page: LoadedFolders;
};

/** An expanded branch owns its pages, regardless of the central file list. */
export function useSidebarBranch(parent: string, open: boolean, read: ReadFolderPage | undefined, generation: number) {
  const cache = useRef<CachedFolders | null>(null);
  const [page, setPage] = useState<CachedFolders | null>(null);
  const [wanted, setWanted] = useState(1);
  const [retry, setRetry] = useState(0);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!open || !read) return;
    const stored = cache.current;
    const previous = stored?.read === read && stored.generation === generation ? stored.page : undefined;
    if (previous && (previous.pages >= wanted || previous.next === null)) return;
    const controller = new AbortController();
    const { signal } = controller;
    // A new generation of a branch already shown reloads out of sight.
    const quiet = quietReload(stored, read, generation);
    setLoading(!quiet);
    if (!quiet) setFailed(false);
    async function request(load: ReadFolderPage) {
      try {
        return await readSidebarPages(load, parent, wanted, signal, previous);
      } catch (reason) {
        if (signal.aborted || !isUserError(reason) || reason.code !== 'catalog_changed') throw reason;
        // A catalog write or an expired cursor can intervene even before the
        // window learns of a new generation. Restart only this branch.
        return readSidebarPages(load, parent, wanted, signal);
      }
    }
    void request(read).then((result) => {
      if (signal.aborted) return;
      const current = { read, generation, page: result };
      cache.current = current;
      setPage(current);
      setLoading(false);
      setFailed(false);
    }, () => {
      if (signal.aborted) return;
      setFailed(true);
      setLoading(false);
    });
    return () => controller.abort();
  }, [parent, open, read, generation, wanted, retry]);

  return {
    page: page?.read === read ? page?.page : undefined,
    loading,
    failed,
    more: () => setWanted((pages) => pages + 1),
    retry: () => setRetry((count) => count + 1),
  };
}
