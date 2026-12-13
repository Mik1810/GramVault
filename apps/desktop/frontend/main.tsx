import { StrictMode } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { App } from './App';
import { initializeAppearance } from './appearance';
import { LanguageProvider } from './i18n';
import './styles.css';

async function mount() {
  const native = isTauri();
  await initializeAppearance();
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
