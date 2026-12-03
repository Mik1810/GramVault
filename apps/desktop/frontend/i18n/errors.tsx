// Errors from the core (#76): a code the window translates, the values its
// text needs and a technical detail in English, already cleaned of personal
// data by the core. The detail stays hidden under "Details" until asked for.
import { Check, ChevronRight, Copy } from 'lucide-react';
import { useState } from 'react';
import { t, useI18n, type Key, type Params } from './index';
import { en } from './locales/en';

export type UserError = { code: string; params?: Record<string, string>; detail?: string };

export function isUserError(value: unknown): value is UserError {
  return typeof value === 'object' && value !== null && typeof (value as UserError).code === 'string';
}

/** What a rejected invoke() gave, as an error the window can show. */
export function toUserError(reason: unknown): UserError {
  if (isUserError(reason)) return reason;
  return { code: 'unexpected', detail: typeof reason === 'string' ? reason : undefined };
}

function known(code: string): code is keyof typeof en.errors {
  return code in en.errors;
}

/** The text of an error in the current language; an unknown code reads as unexpected. */
export function errorText(error: UserError | null | undefined): string {
  if (!error) return t('errors.unexpected');
  const params: Params = {};
  // Limits arrive as text; numbers are formatted in the user's language.
  for (const [name, value] of Object.entries(error.params ?? {})) params[name] = /^\d+$/.test(value) ? Number(value) : value;
  return t((known(error.code) ? `errors.${error.code}` : 'errors.unexpected') as Key, params);
}

/** The line a user copies into a bug report: code and detail, nothing personal. */
export function errorReport(error: UserError): string {
  return error.detail ? `${error.code}: ${error.detail}` : error.code;
}

/**
 * A collapsed "Details" box under an error, with the code and the technical
 * detail and a button that copies them for a report.
 */
export function ErrorDetails({ error }: { error: UserError | null | undefined }) {
  const { t } = useI18n();
  const [copied, setCopied] = useState(false);
  if (!error) return null;
  const report = errorReport(error);
  const copy = () => void navigator.clipboard?.writeText(report).then(() => {
    setCopied(true);
    window.setTimeout(() => setCopied(false), 2000);
  }, () => undefined);
  return <details className="error-details">
    <summary><ChevronRight aria-hidden="true" />{t('errorBox.details')}</summary>
    <div className="error-details-body">
      <code>{report}</code>
      <button type="button" className="error-copy" onClick={copy}>
        {copied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}
        {copied ? t('errorBox.copied') : t('errorBox.copy')}
      </button>
    </div>
  </details>;
}

/** An error message with its details box, for alerts and notices. */
export function ErrorMessage({ error, prefix, className }: { error: UserError | null | undefined; prefix?: string; className?: string }) {
  if (!error) return null;
  return <div role="alert" className={className ? `error-message ${className}` : 'error-message'}>
    <p>{prefix ? `${prefix}: ` : ''}{errorText(error)}</p>
    <ErrorDetails error={error} />
  </div>;
}
