import { invoke, isTauri } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';
import { CatalogExplorer, type Source } from './CatalogExplorer';
import { Explorer } from './Explorer';
import { TelegramPanel } from './TelegramPanel';
import { useLive } from './live';
import { folderEntries, folderPath } from './demo';

const collator = new Intl.Collator('it', { numeric: true, sensitivity: 'base' });

function demoFolders(id: string) {
  return folderEntries(id).filter((entry) => entry.kind === 'folder');
}

function DemoExplorer({ switchArchive }: { switchArchive?: () => void }) {
  const [folderId, setFolderId] = useState('uni');
  const [selectedId, select] = useState<string | null>('algorithms');
  const [expanded, setExpanded] = useState(() => new Set(['root', 'docs']));
  const [query, setQuery] = useState('');
  const [ascending, setAscending] = useState(true);
  const prefix = query.trim().normalize('NFC').toLocaleLowerCase('it');
  const shown = folderEntries(folderId).filter((entry) => entry.name.normalize('NFC').toLocaleLowerCase('it').startsWith(prefix)).sort((left, right) => {
    if (left.kind !== right.kind) return left.kind === 'folder' ? -1 : 1;
    return collator.compare(left.name, right.name) * (ascending ? 1 : -1);
  });

  function navigate(id: string) {
    setFolderId(id);
    select(null);
    setQuery('');
    setExpanded((previous) => new Set([...previous, ...folderPath(id).slice(0, -1).map((folder) => folder.id)]));
  }

  function toggle(id: string) {
    setExpanded((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  return <Explorer path={folderPath(folderId)} shown={shown} selectedId={selectedId} select={select}
    query={query} search={(text) => { setQuery(text); select(null); }} ascending={ascending}
    sort={() => setAscending((value) => !value)} navigate={navigate} toggle={toggle} folders={demoFolders}
    expanded={expanded} switchArchive={switchArchive} />;
}

function CatalogLauncher() {
  const live = useLive();
  const [sources, setSources] = useState<Source[] | null>(null);
  const [choice, setChoice] = useState<Source | 'demo' | 'telegram' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [scan, setScan] = useState(0);

  useEffect(() => {
    let active = true;
    void invoke<Source[]>('catalog_sources').then((list) => {
      if (!active) return;
      setSources(list);
      if (list.length === 1 && scan === 0) setChoice((previous) => previous ?? list[0]);
    }, (reason: unknown) => {
      if (active) setError(typeof reason === 'string' ? reason : 'Impossibile trovare i cataloghi locali.');
    });
    return () => { active = false; };
  }, [scan]);

  if (choice === 'demo') return <DemoExplorer switchArchive={() => setChoice(null)} />;
  if (choice === 'telegram') return <TelegramPanel live={live} back={() => { setSources(null); setScan((value) => value + 1); setChoice(null); }} />;
  if (choice) return <CatalogExplorer key={`${choice.account}:${choice.vault}`} source={choice} live={live} switchArchive={() => setChoice(null)} />;

  return <main className="catalog-launcher">
    <section className="catalog-card">
      <p className="section-label">GramVault</p>
      <h1>Archivio locale</h1>
      {error ? <p role="alert">{error}</p> : sources === null ? <p role="status">Ricerca dei cataloghi locali…</p>
        : sources.length === 0 ? <p>Nessun catalogo locale trovato. Puoi esplorare l’interfaccia con l’archivio dimostrativo.</p>
        : <><p>Scegli un catalogo da aprire in sola lettura.</p>
          <ul>{sources.map((source) => <li key={`${source.account}:${source.vault}`}>
            <button className="action" onClick={() => setChoice(source)}>Account {source.account} · {source.vault}</button>
          </li>)}</ul></>}
      <div className="actions">
        <button className="action primary" onClick={() => setChoice('telegram')}>Telegram e vault</button>
        <button className="action" onClick={() => setChoice('demo')}>Apri demo</button>
        {(sources !== null || error) && <button className="action" onClick={() => { setSources(null); setError(null); setScan((value) => value + 1); }}>Cerca di nuovo</button>}
      </div>
    </section>
  </main>;
}

export function App() {
  return isTauri() ? <CatalogLauncher /> : <DemoExplorer />;
}
