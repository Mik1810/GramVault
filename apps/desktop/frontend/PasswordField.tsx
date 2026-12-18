import { Eye, EyeOff } from 'lucide-react';
import { useEffect, useState, type InputHTMLAttributes } from 'react';
import { t } from './i18n';

/**
 * A password input with an eye button that shows or hides what was typed,
 * as in Windows' own password boxes. The text is hidden again when the
 * field is emptied, so the next password starts hidden.
 */
export function PasswordField(props: Omit<InputHTMLAttributes<HTMLInputElement>, 'type'>) {
  const [visible, setVisible] = useState(false);
  const empty = props.value === '';
  useEffect(() => { if (empty) setVisible(false); }, [empty]);
  const shown = visible;
  const label = t(shown ? 'common.hidePassword' : 'common.showPassword');
  return <span className="password-field">
    <input {...props} type={shown ? 'text' : 'password'} />
    <button type="button" className="password-eye" aria-label={label} title={label} aria-pressed={shown}
      disabled={props.disabled}
      // The focus stays in the field while the button is pressed.
      onMouseDown={(event) => event.preventDefault()}
      onClick={() => setVisible(!shown)}>
      {shown ? <EyeOff aria-hidden="true" /> : <Eye aria-hidden="true" />}
    </button>
  </span>;
}
