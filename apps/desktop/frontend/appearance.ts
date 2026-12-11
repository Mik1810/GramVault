import { invoke, isTauri } from '@tauri-apps/api/core';

export type Appearance = 'light' | 'dark' | 'system';
type Theme = Exclude<Appearance, 'system'>;

const storageKey = 'gramvault.appearance';
const system = window.matchMedia('(prefers-color-scheme: dark)');

function readAppearance(): Appearance {
  try {
    const saved = window.localStorage.getItem(storageKey);
    if (saved === 'light' || saved === 'system') return saved;
  } catch { /* use the default when the storage is unavailable */ }
  return 'dark';
}

let appearance = readAppearance();
let revision = 0;
let nativeUpdate = Promise.resolve();
let resolvingSystem = false;

export function currentAppearance(): Appearance {
  return appearance;
}

function paint(theme: Theme) {
  document.documentElement.dataset.theme = theme;
}

function systemTheme(): Theme {
  return system.matches ? 'dark' : 'light';
}

// Listen for the effective system appearance for the entire window lifetime,
// including while a screen other than Settings is open.
system.addEventListener('change', () => {
  if (appearance === 'system' && !resolvingSystem) paint(systemTheme());
});

window.addEventListener('gramvault-system-dark', () => {
  if (appearance === 'system') paint('dark');
});
window.addEventListener('gramvault-system-light', () => {
  if (appearance === 'system') paint('light');
});

async function applyAppearance(value: Appearance) {
  const started = ++revision;
  appearance = value;
  const native = isTauri();
  resolvingSystem = native && value === 'system';
  paint(value === 'system' ? systemTheme() : value);
  if (!native) return;

  const resolved = nativeUpdate.then(() => invoke<boolean>('set_appearance', { appearance: value }));
  nativeUpdate = resolved.then(() => undefined, () => undefined);
  try {
    const dark = await resolved;
    // GTK and WebView2 may emit a media change while releasing a forced theme.
    // Apply the resolved system colour before resuming the listener.
    if (value === 'system' && started === revision && typeof dark === 'boolean') {
      paint(dark ? 'dark' : 'light');
    }
  } catch (error) {
    console.warn('GramVault could not set the native appearance', error);
    if (started === revision && value === 'system') paint(systemTheme());
  } finally {
    if (started === revision) resolvingSystem = false;
  }
}

export function initializeAppearance(): Promise<void> {
  return applyAppearance(appearance);
}

export function saveAppearance(value: Appearance) {
  try { window.localStorage.setItem(storageKey, value); } catch { /* keep it for this session */ }
  void applyAppearance(value);
}
