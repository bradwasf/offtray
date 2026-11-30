import { type KeyboardEvent, type PointerEvent, useRef } from 'react';

interface SeparatorProps {
  label: string;
  value: number;
  min: number;
  max: number;
  defaultValue: number;
  onChange: (value: number) => void;
  /** +1 when dragging right grows the pane on the left. */
  direction?: 1 | -1;
}

/** Resizable pane divider: a focusable `separator` with arrow keys, Home/End and pointer drag. */
export function Separator({
  label,
  value,
  min,
  max,
  defaultValue,
  onChange,
  direction = 1,
}: SeparatorProps) {
  const drag = useRef<{ x: number; v: number } | null>(null);
  const clamp = (v: number) => Math.round(Math.min(max, Math.max(min, v)));

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = e.shiftKey ? 48 : 16;
    if (e.key === 'ArrowLeft') onChange(clamp(value - step * direction));
    else if (e.key === 'ArrowRight') onChange(clamp(value + step * direction));
    else if (e.key === 'Home') onChange(min);
    else if (e.key === 'End') onChange(max);
    else if (e.key === 'Enter') onChange(defaultValue);
    else return;
    e.preventDefault();
  };

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { x: e.clientX, v: value };
    document.documentElement.dataset.resizing = 'true';
  };
  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    if (!drag.current) return;
    onChange(clamp(drag.current.v + (e.clientX - drag.current.x) * direction));
  };
  const end = () => {
    drag.current = null;
    delete document.documentElement.dataset.resizing;
  };

  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      aria-valuenow={value}
      aria-valuemin={min}
      aria-valuemax={max}
      tabIndex={0}
      className="pane-separator"
      onKeyDown={onKeyDown}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={end}
      onPointerCancel={end}
      onDoubleClick={() => onChange(defaultValue)}
    />
  );
}
