/** The parts of a key event that decide whether Ctrl+V pastes files. */
export type PasteKey = {
  key: string; ctrlKey: boolean; metaKey: boolean; altKey: boolean; shiftKey: boolean;
  repeat: boolean; defaultPrevented: boolean; isComposing: boolean;
  /** A dialog covers the window: the folder behind it is out of reach. */
  dialogOpen: boolean;
  /** The focused element's tag and whether it is editable text. */
  target: { tagName: string; isContentEditable: boolean } | null;
};

const TEXT_FIELDS = new Set(['INPUT', 'TEXTAREA', 'SELECT']);

/**
 * Ctrl+V (Cmd+V) outside a text field: the files copied in the system's
 * file manager go to the open folder. In a field the text is pasted as usual.
 */
export function pastesFiles(event: PasteKey): boolean {
  if (event.dialogOpen) return false;
  if (event.key.toLowerCase() !== 'v' || !(event.ctrlKey || event.metaKey)) return false;
  if (event.altKey || event.shiftKey || event.repeat || event.defaultPrevented || event.isComposing) return false;
  const target = event.target;
  return !target || !(TEXT_FIELDS.has(target.tagName) || target.isContentEditable);
}
