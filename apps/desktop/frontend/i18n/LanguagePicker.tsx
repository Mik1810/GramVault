import { ChevronDown } from 'lucide-react';
import { LANGUAGES, useI18n, type Language } from './index';

/**
 * A drop-down of the available languages, each named in its own language
 * (Italiano, English) so anyone can find theirs. It keeps the same size
 * however many languages are added.
 */
export function LanguagePicker() {
  const { language, setLanguage, t } = useI18n();
  return <label className="language-picker">
    <span className="sr-only">{t('language.label')}</span>
    <select value={language} onChange={(event) => setLanguage(event.target.value as Language)}>
      {(Object.keys(LANGUAGES) as Language[]).map((code) => <option key={code} value={code} lang={code}>{LANGUAGES[code].name}</option>)}
    </select>
    <ChevronDown aria-hidden="true" />
  </label>;
}
