export type Folder = {
  id: string;
  parentId: string | null;
  name: string;
  modified?: string;
  kind: 'folder';
};

export type DemoFile = {
  id: string;
  parentId: string;
  name: string;
  modified: string;
  kind: 'file';
  bytes: number;
  version: number;
  status: 'verified' | 'pending';
};

export type CatalogFile = {
  id: string;
  parentId: string;
  name: string;
  kind: 'file';
  modified?: never;
  bytes: string | null;
  revision: string;
  versionId: string | null;
  status: 'available' | 'unknown' | 'inaccessible' | 'missing';
  /** When the current version was uploaded to the channel. */
  uploadedAt?: string | null;
};

export type FileEntry = DemoFile | CatalogFile;
export type Entry = Folder | FileEntry;

const entries: Entry[] = [
  { id: 'root', parentId: null, name: 'Archivio', modified: '2025-03-20T11:38:00Z', kind: 'folder' },
  { id: 'docs', parentId: 'root', name: 'Documenti', modified: '2025-03-20T11:38:00Z', kind: 'folder' },
  { id: 'uni', parentId: 'docs', name: 'Università', modified: '2025-03-20T11:38:00Z', kind: 'folder' },
  { id: 'notes', parentId: 'uni', name: 'Appunti', modified: '2025-03-14T10:24:00Z', kind: 'folder' },
  { id: 'exercises', parentId: 'uni', name: 'Esercizi', modified: '2025-03-18T16:07:00Z', kind: 'folder' },
  { id: 'photos', parentId: 'root', name: 'Foto', modified: '2025-03-12T09:10:00Z', kind: 'folder' },
  { id: 'projects', parentId: 'root', name: 'Progetti', modified: '2025-03-13T15:28:00Z', kind: 'folder' },
  { id: 'algorithms', parentId: 'uni', name: 'Algoritmi.pdf', modified: '2025-03-20T11:38:00Z', kind: 'file', bytes: 2_400_000, version: 3, status: 'verified' },
  { id: 'lecture', parentId: 'uni', name: 'Lezione-07.pdf', modified: '2025-03-19T14:52:00Z', kind: 'file', bytes: 1_100_000, version: 1, status: 'verified' },
  { id: 'project', parentId: 'uni', name: 'Progetto.zip', modified: '2025-03-17T18:21:00Z', kind: 'file', bytes: 8_700_000, version: 1, status: 'pending' },
  { id: 'bibliography', parentId: 'uni', name: 'Bibliografia.md', modified: '2025-03-16T09:17:00Z', kind: 'file', bytes: 34_000, version: 1, status: 'verified' },
  { id: 'graphs', parentId: 'notes', name: 'Grafi.md', modified: '2025-03-14T10:24:00Z', kind: 'file', bytes: 9_000, version: 2, status: 'verified' },
  { id: 'ex-sheet', parentId: 'exercises', name: 'Esercizi-01.pdf', modified: '2025-03-18T16:07:00Z', kind: 'file', bytes: 328_000, version: 1, status: 'verified' },
  { id: 'readme', parentId: 'projects', name: 'README.md', modified: '2025-03-13T15:28:00Z', kind: 'file', bytes: 4_000, version: 1, status: 'verified' },
];

const folders = new Map(entries.filter((entry) => entry.kind === 'folder').map((folder) => [folder.id, folder]));
const children = new Map<string, Entry[]>();
for (const entry of entries) {
  if (entry.parentId === null) continue;
  const siblings = children.get(entry.parentId);
  if (siblings) siblings.push(entry);
  else children.set(entry.parentId, [entry]);
}

export function folderPath(id: string): Folder[] {
  const path: Folder[] = [];
  for (let folder = folders.get(id); folder; folder = folders.get(folder.parentId ?? '')) {
    path.push(folder);
  }
  return path.reverse();
}

export function folderEntries(id: string): readonly Entry[] {
  return children.get(id) ?? [];
}
