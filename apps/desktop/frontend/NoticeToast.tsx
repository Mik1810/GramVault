import { X } from 'lucide-react';
import { useI18n } from './i18n';
import { ErrorDetails, type UserError } from './i18n/errors';

/** One notice of the stack at the bottom right: a failure stays until closed. */
export function NoticeToast({ message, failed, error, close }: {
  message: string; failed: boolean;
  /** Keeps the technical detail one click away. */
  error?: UserError;
  close: (() => void) | undefined;
}) {
  const { t } = useI18n();
  return <div className={`toast${failed ? ' failed' : ''}${error ? ' with-report' : ''}`} role="status" aria-live="polite">
    {error ? <div className="toast-report"><span>{message}</span><ErrorDetails error={error} /></div> : <span>{message}</span>}
    <button type="button" className="toast-close" aria-label={t('toast.close')} title={t('toast.close')} onClick={close}><X aria-hidden="true" /></button>
  </div>;
}
