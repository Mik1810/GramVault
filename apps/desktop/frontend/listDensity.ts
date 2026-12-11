export const LIST_DENSITIES = [
  { id: 'compact', height: 28 },
  { id: 'standard', height: 32 },
  { id: 'comfortable', height: 40 },
] as const;

const storageKey = 'gramvault.list-density';
type ListDensity = typeof LIST_DENSITIES[number];

function storedDensity(): ListDensity {
  try {
    const saved = window.localStorage.getItem(storageKey);
    return LIST_DENSITIES.find(({ id }) => id === saved) ?? LIST_DENSITIES[1];
  } catch {
    return LIST_DENSITIES[1];
  }
}

let density = storedDensity();

export function listDensity(): ListDensity {
  return density;
}

export function setListDensity(value: ListDensity) {
  density = value;
  try { window.localStorage.setItem(storageKey, value.id); } catch { /* keep it for this session */ }
}
