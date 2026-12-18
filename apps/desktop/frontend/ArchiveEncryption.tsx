import { invoke } from '@tauri-apps/api/core';
import { Copy } from 'lucide-react';
import { useState } from 'react';
import { PasswordField } from './PasswordField';
import { t } from './i18n';

export type Encryption = { password: string; recovery_key: string; recovery_saved: true };
export type NewArchive = { title: string; encryption?: Encryption };

const generateRecovery = () => invoke<string>('new_archive_recovery_key');

export function useArchiveEncryption(generate = generateRecovery) {
  const [enabled, setEnabled] = useState(false);
  const [password, setPassword] = useState('');
  const [repeat, setRepeat] = useState('');
  const [key, setKey] = useState('');
  const [saved, setSaved] = useState(false);
  const [working, setWorking] = useState(false);
  const [feedback, setFeedback] = useState<'copied' | 'copyFailed' | 'generationFailed' | null>(null);
  const passwordValid = [...password].length >= 12 && !!password.trim() && password === repeat;

  function clear() {
    setPassword('');
    setRepeat('');
    setKey('');
    setSaved(false);
    setFeedback(null);
  }

  async function prepareRecovery() {
    if (!passwordValid || working) return;
    setWorking(true);
    setFeedback(null);
    try { setKey(await generate()); }
    catch { setFeedback('generationFailed'); }
    finally { setWorking(false); }
  }

  async function copy() {
    try { await navigator.clipboard.writeText(key); setFeedback('copied'); }
    catch { setFeedback('copyFailed'); }
  }

  const fields = <section className="archive-encryption">
    <div className="archive-encryption-switch">
      <div>
        <strong id="archive-encryption-title">{t('archiveEncryption.enable')}</strong>
        <p className="hint" id="archive-encryption-hint">{t('archiveEncryption.hint')}</p>
      </div>
      <span className="archive-encryption-state" aria-hidden="true">{t(enabled ? 'settings.on' : 'settings.off')}</span>
      <button type="button" className="switch" role="switch" aria-checked={enabled}
        aria-labelledby="archive-encryption-title" aria-describedby="archive-encryption-hint"
        disabled={working} onClick={() => {
          setEnabled(!enabled);
          if (enabled) clear();
        }}><span /></button>
    </div>
    {enabled && <div className="archive-encryption-details">
      <label>{t('archiveEncryption.password')}
        <PasswordField autoComplete="new-password" maxLength={1024} value={password}
          aria-describedby="archive-password-hint" onChange={(event) => setPassword(event.target.value)} />
      </label>
      <label>{t('archiveEncryption.repeat')}
        <PasswordField autoComplete="new-password" maxLength={1024} value={repeat}
          aria-describedby="archive-password-hint" onChange={(event) => setRepeat(event.target.value)} />
      </label>
      <p className="hint" id="archive-password-hint">{repeat && password !== repeat
        ? t('archiveEncryption.mismatch') : t('archiveEncryption.minimum')}</p>
      {key ? <div className="archive-recovery">
        <div className="archive-recovery-head">
          <label htmlFor="archive-recovery-key">{t('archiveEncryption.recovery')}</label>
          <button type="button" className="action" onClick={() => void copy()}>
            <Copy aria-hidden="true" size={14} /> {t('archiveEncryption.copy')}
          </button>
        </div>
        <textarea id="archive-recovery-key" readOnly rows={2} value={key} spellCheck={false} autoComplete="off"
          onFocus={(event) => event.target.select()} />
        <p className="hint">{t('archiveEncryption.loss')}</p>
        <label className="archive-recovery-saved">
          <input type="checkbox" checked={saved} onChange={(event) => setSaved(event.target.checked)} />
          {t('archiveEncryption.saved')}
        </label>
      </div> : <button type="button" className="action" disabled={!passwordValid || working} onClick={() => void prepareRecovery()}>
        {t(working ? 'archiveEncryption.generating' : 'archiveEncryption.generate')}
      </button>}
      {feedback && <p className="hint" role="status">{t(`archiveEncryption.${feedback}`)}</p>}
    </div>}
  </section>;
  const encryption: Encryption | undefined = enabled && passwordValid && key && saved
    ? { password, recovery_key: key, recovery_saved: true } : undefined;
  return { fields, encryption, ready: !enabled || encryption !== undefined, clear };
}
