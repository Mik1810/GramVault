// Translations (#76). No library: one t() with {placeholders} and plurals,
// one dictionary per language compiled into the app, and a type that makes
// every language define every key. English is the reference.
import { createContext, Fragment, useCallback, useContext, useMemo, useState, type ReactNode } from 'react';
import { en } from './locales/en';
import { it } from './locales/it';

/** A text that changes with a count: `{ one: '1 file', other: '{count} files' }`. */
export type Plural = { one: string; other: string; zero?: string };
type Entry = string | Plural;
/** The shape of a dictionary: the English one, with every text widened to string. */
export type Messages<T = typeof en> = { [K in keyof T]: T[K] extends string ? string : T[K] extends Plural ? Plural : Messages<T[K]> };

/** Every key, as a dotted path: `settings.language.title`. */
type Paths<T, P extends string = ''> = {
  [K in keyof T & string]: T[K] extends Entry ? `${P}${K}` : Paths<T[K], `${P}${K}.`>
}[keyof T & string];
export type Key = Paths<Messages>;
export type Params = Record<string, string | number>;

/** The languages of the app. A new one is added here only when complete. */
export const LANGUAGES = {
  en: { name: 'English', locale: 'en-US', messages: en as Messages },
  it: { name: 'Italiano', locale: 'it-IT', messages: it },
} as const;
export type Language = keyof typeof LANGUAGES;

const STORAGE = 'gramvault.language';

function isLanguage(value: unknown): value is Language {
  return typeof value === 'string' && value in LANGUAGES;
}

/** The saved choice, else the first Windows language the app has, else English. */
function initialLanguage(): Language {
  try {
    const saved = window.localStorage.getItem(STORAGE);
    if (isLanguage(saved)) return saved;
  } catch { /* no saved choice */ }
  for (const tag of navigator.languages ?? [navigator.language]) {
    const base = tag.toLowerCase().split('-')[0];
    if (isLanguage(base)) return base;
  }
  return 'en';
}

let current: Language = initialLanguage();

function lookup(language: Language, key: string): Entry | undefined {
  let node: unknown = LANGUAGES[language].messages;
  for (const part of key.split('.')) {
    if (typeof node !== 'object' || node === null) return undefined;
    node = (node as Record<string, unknown>)[part];
  }
  return typeof node === 'string' || (typeof node === 'object' && node !== null && 'other' in node) ? node as Entry : undefined;
}

function format(language: Language, entry: Entry, params?: Params): string {
  let text: string;
  if (typeof entry === 'string') text = entry;
  else {
    const count = Number(params?.count ?? 0);
    const rule = new Intl.PluralRules(LANGUAGES[language].locale).select(count);
    text = count === 0 && entry.zero !== undefined ? entry.zero : rule === 'one' ? entry.one : entry.other;
  }
  if (!params) return text;
  const numbers = new Intl.NumberFormat(LANGUAGES[language].locale);
  return text.replace(/\{(\w+)\}/g, (match, name: string) => {
    const value = params[name];
    if (value === undefined) return match;
    return typeof value === 'number' ? numbers.format(value) : value;
  });
}

/**
 * The text of `key` in the current language. Usable outside components
 * (labels, helpers), as long as it runs while a component that called
 * useI18n renders, so a change of language redraws it.
 */
export function t(key: Key, params?: Params): string {
  const entry = lookup(current, key) ?? lookup('en', key);
  return entry === undefined ? key : format(current, entry, params);
}

/**
 * Like t(), with React nodes for some placeholders: `{link}` in the text
 * becomes the button given as `link`. The sentence stays whole in the
 * dictionary, so each language puts the node where its grammar wants it.
 */
export function rich(key: Key, nodes: Record<string, ReactNode>, params?: Params): ReactNode[] {
  return t(key, params).split(/(\{\w+\})/).map((part, index) => {
    const name = /^\{(\w+)\}$/.exec(part)?.[1];
    return name !== undefined && name in nodes ? <Fragment key={index}>{nodes[name]}</Fragment> : part;
  });
}

/** The current language and its locale for Intl (dates, numbers, sorting). */
export function language(): Language { return current; }
export function locale(): string { return LANGUAGES[current].locale; }

// Intl objects in the current language, built once per language and options.
// The returned wrappers can live at module level: each call reads the
// language in force, so a change of language applies at the next redraw.
const intl = new Map<string, unknown>();
function cached<T>(kind: string, options: object | undefined, make: (locale: string) => T): T {
  const id = `${kind}|${current}|${JSON.stringify(options ?? {})}`;
  let value = intl.get(id) as T | undefined;
  if (value === undefined) { value = make(locale()); intl.set(id, value); }
  return value;
}
export function dateFormat(options?: Intl.DateTimeFormatOptions) {
  return { format: (value: Date) => cached('date', options, (l) => new Intl.DateTimeFormat(l, options)).format(value) };
}
export function numberFormat(options?: Intl.NumberFormatOptions) {
  return { format: (value: number | bigint) => cached('number', options, (l) => new Intl.NumberFormat(l, options)).format(value) };
}
export function sorter(options?: Intl.CollatorOptions) {
  return { compare: (left: string, right: string) => cached('collator', options, (l) => new Intl.Collator(l, options)).compare(left, right) };
}
/** Computes `make` once per language, for derived data such as sorted lists. */
export function perLanguage<T>(kind: string, make: (locale: string) => T): T {
  return cached(kind, undefined, make);
}

type I18n = { language: Language; locale: string; setLanguage: (language: Language) => void; t: typeof t };
const Context = createContext<I18n | null>(null);

export function LanguageProvider({ children }: { children: ReactNode }) {
  const [chosen, setChosen] = useState<Language>(current);
  const setLanguage = useCallback((next: Language) => {
    current = next;
    try { window.localStorage.setItem(STORAGE, next); } catch { /* kept for this session */ }
    document.documentElement.lang = next;
    setChosen(next);
  }, []);
  // t() reads `current`; the value changes with the language so every
  // component using useI18n redraws with the new texts.
  const value = useMemo<I18n>(() => ({ language: chosen, locale: LANGUAGES[chosen].locale, setLanguage, t: (key, params) => t(key, params) }), [chosen, setLanguage]);
  document.documentElement.lang = chosen;
  return <Context.Provider value={value}>{children}</Context.Provider>;
}

/** Texts, language and language change; components that show text call it. */
export function useI18n(): I18n {
  const value = useContext(Context);
  if (!value) throw new Error('useI18n outside LanguageProvider');
  return value;
}
