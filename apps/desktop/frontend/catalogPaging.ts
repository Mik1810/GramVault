/** Columns the file list can be ordered by; folders always come first. */
export type SortKey = 'name' | 'type' | 'size' | 'uploaded';

export type CatalogQuery = {
  folder: string | null;
  prefix: string;
  cursor: string | null;
  trash: boolean;
  sort: SortKey;
  descending: boolean;
  generation: number;
};

/** A cursor can only advance the list that produced it. */
export function sameCatalogList(a: CatalogQuery, b: CatalogQuery): boolean {
  return a.generation === b.generation && a.folder === b.folder && a.prefix.trim() === b.prefix.trim()
    && a.trash === b.trash && a.sort === b.sort && a.descending === b.descending;
}

export function canAppendCatalogPage(request: CatalogQuery, displayed: CatalogQuery, next: string | null): boolean {
  return request.cursor !== null && request.cursor === next && sameCatalogList(request, displayed);
}
