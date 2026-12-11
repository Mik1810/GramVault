import { useState, type ReactNode } from 'react';

type Props = {
  id: string;
  label: string;
  options: readonly { label: string; valueText: string }[];
  selected: number;
  onSelect: (index: number) => void;
  children?: ReactNode;
};

/** Free pointer movement with a snap on release. Keys move a full step. */
export function DiscreteSlider({ id, label, options, selected, onSelect, children }: Props) {
  const [drag, setDrag] = useState<number | null>(null);
  const position = drag ?? selected;
  const nearest = Math.round(position);
  const last = options.length - 1;
  const value = options[nearest].valueText;

  function commit(position: number) {
    const index = Math.round(position);
    setDrag(null);
    if (index !== selected) onSelect(index);
  }

  return <div className="discrete-setting">
    <label htmlFor={id}>{label}</label>
    <span className="discrete-value" id={`${id}-value`} aria-live="polite">{value}</span>
    <div className="discrete-slider">
      <div className="discrete-track" aria-hidden="true"><i style={{ width: `${position / last * 100}%` }} /></div>
      <input id={id} type="range" min={0} max={last} step={drag === null ? 1 : 'any'} value={position}
        aria-valuetext={value} aria-describedby={`${id}-value`}
        onPointerDown={(event) => {
          if (!event.isPrimary || event.button !== 0) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          setDrag(selected);
        }}
        onChange={(event) => drag === null ? commit(event.currentTarget.valueAsNumber) : setDrag(event.currentTarget.valueAsNumber)}
        onPointerUp={(event) => { if (event.isPrimary && drag !== null) commit(event.currentTarget.valueAsNumber); }}
        onLostPointerCapture={() => setDrag(null)}
        onPointerCancel={() => setDrag(null)} />
      <div className="discrete-ticks" aria-hidden="true">{options.map(({ label }, index) =>
        <span key={index} className={index === nearest ? 'selected' : undefined}
          style={{ left: `${index / last * 100}%` }}>{label}</span>)}</div>
    </div>
    {children}
  </div>;
}
