import { StrictMode } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { App } from './App';
import { initializeAppearance } from './appearance';
import { applyTextSize } from './textSize';
import { LanguageProvider } from './i18n';
import './styles.css';

async function mount() {
  const native = isTauri();
  // The web view's own menu (Reload, Inspect...) is not GramVault's: text
  // fields keep it for copy and paste, the file list has its own.
  if (native && !import.meta.env.DEV) {
    document.addEventListener('contextmenu', (event) => {
      const target = event.target;
      if (target instanceof HTMLElement && (target.closest('input, textarea') || target.isContentEditable)) return;
      event.preventDefault();
    });
  }
  await initializeAppearance();
  // The saved text size before the first screen, so nothing jumps.
  applyTextSize();
  const root = createRoot(document.getElementById('root')!);
  flushSync(() => root.render(
    <StrictMode>
      <LanguageProvider>
        <App />
      </LanguageProvider>
    </StrictMode>,
  ));
  if (native) {
    await invoke('show_main_window').catch((error: unknown) => console.warn('GramVault could not show the window', error));
  }
}

void mount();
