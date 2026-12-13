/** Resolve the requested folder against the breadcrumb of the displayed view. */
export function catalogDropFolder(requested: string | null, path: readonly { id: string }[]): string | null {
  const shown = path.at(-1)?.id;
  return shown !== undefined && shown === (requested ?? path[0]?.id) ? shown : null;
}
