import * as Flags from 'country-flag-icons/react/3x2';
import { getCountries, getCountryCallingCode, type CountryCode } from 'libphonenumber-js/min';
import { ChevronDown, Search } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { perLanguage, useI18n } from './i18n';

type Country = { code: CountryCode; name: string; dial: string };

/** Every country, named and sorted in the app's language. */
function countryList(): Country[] {
  return perLanguage('countries', (locale) => {
    const names = new Intl.DisplayNames([locale], { type: 'region' });
    return getCountries()
      .map((code) => ({ code, name: names.of(code) ?? code, dial: getCountryCallingCode(code) }))
      .sort((a, b) => a.name.localeCompare(b.name, locale));
  });
}

/** The country of the system language (it-IT → IT), Italy otherwise. */
function defaultCountry(): Country {
  const region = navigator.language.split('-')[1]?.toUpperCase();
  const countries = countryList();
  return countries.find((country) => country.code === region) ?? countries.find((country) => country.code === 'IT')!;
}

function Flag({ code }: { code: CountryCode }) {
  const Icon = (Flags as Record<string, (props: { title?: string; className?: string }) => React.ReactElement>)[code];
  return Icon ? <Icon className="flag" /> : <span className="flag" />;
}

/**
 * Country prefix (flag, searchable list) and the number beside it. The value
 * given to `change` is the full international number, "+39…": digits only,
 * or the number as typed when it already starts with "+".
 */
export function PhoneField({ change, disabled }: { change: (value: string) => void; disabled: boolean }) {
  const { language, t } = useI18n();
  const [country, setCountry] = useState(defaultCountry);
  const [number, setNumber] = useState('');
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const box = useRef<HTMLDivElement>(null);
  const numberField = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const digits = number.replace(/[^\d+]/g, '');
    change(!digits ? '' : digits.startsWith('+') ? digits : `+${country.dial}${digits}`);
  }, [number, country, change]);

  useEffect(() => {
    if (!open) return;
    const close = (event: PointerEvent) => { if (!box.current?.contains(event.target as Node)) setOpen(false); };
    window.addEventListener('pointerdown', close);
    return () => window.removeEventListener('pointerdown', close);
  }, [open]);

  const shown = useMemo(() => {
    const countries = countryList();
    const text = query.trim().toLowerCase().replace(/^\+/, '');
    if (!text) return countries;
    return countries.filter((item) => item.name.toLowerCase().includes(text) || item.dial.startsWith(text) || item.code.toLowerCase() === text);
  }, [query, language]);

  function pick(next: Country) {
    setCountry(next);
    setOpen(false);
    setQuery('');
    numberField.current?.focus();
  }

  return <div className="phone-field" ref={box}>
    <button type="button" className="phone-prefix" disabled={disabled} aria-haspopup="listbox" aria-expanded={open}
      aria-label={t('phone.prefix', { country: countryList().find((item) => item.code === country.code)?.name ?? country.name, dial: country.dial })} onClick={() => setOpen((value) => !value)}>
      <Flag code={country.code} /><span>+{country.dial}</span><ChevronDown aria-hidden="true" />
    </button>
    <input ref={numberField} type="tel" inputMode="tel" aria-label={t('signIn.phone.label')} value={number} autoComplete="off" spellCheck={false}
      maxLength={32} placeholder={t('phone.number')} disabled={disabled} autoFocus onChange={(event) => setNumber(event.target.value)} />
    {open && <div className="phone-menu">
      <label className="phone-search"><Search aria-hidden="true" />
        <input value={query} placeholder={t('phone.search')} aria-label={t('phone.search')} autoFocus
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Escape') { event.stopPropagation(); setOpen(false); }
            if (event.key === 'Enter' && shown[0]) { event.preventDefault(); pick(shown[0]); }
          }} />
      </label>
      <ul role="listbox" aria-label={t('phone.countries')}>
        {shown.map((item) => <li key={item.code}>
          <button type="button" role="option" aria-selected={item.code === country.code} onClick={() => pick(item)}>
            <Flag code={item.code} /><span className="phone-country">{item.name}</span><span className="phone-dial">+{item.dial}</span>
          </button>
        </li>)}
        {shown.length === 0 && <li className="hint">{t('phone.none')}</li>}
      </ul>
    </div>}
  </div>;
}
