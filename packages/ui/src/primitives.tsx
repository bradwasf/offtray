import {
  type ButtonHTMLAttributes,
  type HTMLAttributes,
  type InputHTMLAttributes,
  type ReactNode,
  forwardRef,
  useId,
} from 'react';

const cx = (...parts: (string | false | null | undefined)[]) => parts.filter(Boolean).join(' ');

/* ------------------------------------------------------------------ Button */

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger';

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: 'sm' | 'md';
  icon?: ReactNode;
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  { variant = 'secondary', size = 'md', icon, className, children, type = 'button', ...rest },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      className={cx('ui-btn', `ui-btn--${variant}`, `ui-btn--${size}`, className)}
      {...rest}
    >
      {icon ? (
        <span className="ui-btn__icon" aria-hidden="true">
          {icon}
        </span>
      ) : null}
      {children}
    </button>
  );
});

/* -------------------------------------------------------------- IconButton */

export interface IconButtonProps extends Omit<
  ButtonHTMLAttributes<HTMLButtonElement>,
  'aria-label'
> {
  /** Accessible name; also shown as the hover/focus tooltip. */
  label: string;
  /** Optional shortcut shown in the tooltip, e.g. "E". */
  shortcut?: string;
  size?: 'sm' | 'md';
  active?: boolean;
  tooltip?: 'top' | 'bottom' | 'none';
}

export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  {
    label,
    shortcut,
    size = 'md',
    active,
    tooltip = 'bottom',
    className,
    children,
    type = 'button',
    ...rest
  },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      aria-label={label}
      data-tip={tooltip === 'none' ? undefined : shortcut ? `${label}  ${shortcut}` : label}
      data-tip-pos={tooltip}
      className={cx('ui-icon-btn', `ui-icon-btn--${size}`, active && 'is-active', className)}
      {...rest}
    >
      {children}
    </button>
  );
});

/* --------------------------------------------------------------------- Kbd */

export function Kbd({ children, className }: { children: ReactNode; className?: string }) {
  return <kbd className={cx('ui-kbd', className)}>{children}</kbd>;
}

/* ----------------------------------------------------------------- Spinner */

export function Spinner({ size = 14, label }: { size?: number; label?: string }) {
  return (
    <span
      className="ui-spinner"
      style={{ width: size, height: size }}
      role={label ? 'status' : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
    />
  );
}

/* -------------------------------------------------------------- AccountDot */

/** Account identity marker. Decorative: always pair it with the account name in text or a label. */
export function AccountDot({
  colorIndex,
  shape = 'dot',
  className,
}: {
  colorIndex: number;
  shape?: 'dot' | 'bar' | 'square';
  className?: string;
}) {
  const idx = Math.min(7, Math.max(0, Math.trunc(colorIndex)));
  return (
    <span
      aria-hidden="true"
      className={cx('ui-acct', `ui-acct--${shape}`, className)}
      style={{ background: `var(--acct-${idx})` }}
    />
  );
}

/* ------------------------------------------------------------------ Avatar */

/**
 * Removes every `<...>` part (the address in "Name <address>"). A scan, not
 * a regular expression: names come from mail, and `/<[^>]*>/` takes
 * quadratic time on a long run of "<" with no ">".
 */
function withoutAngleParts(text: string): string {
  let out = '';
  let at = 0;
  for (;;) {
    const open = text.indexOf('<', at);
    const close = open < 0 ? -1 : text.indexOf('>', open + 1);
    if (close < 0) return out + text.slice(at);
    out += text.slice(at, open);
    at = close + 1;
  }
}

export function initialsOf(nameOrAddress: string): string {
  const cleaned = withoutAngleParts(nameOrAddress).trim();
  const local =
    cleaned.includes('@') && !cleaned.includes(' ') ? (cleaned.split('@')[0] ?? '') : cleaned;
  const words = local.split(/[\s._-]+/u).filter(Boolean);
  const first = [...(words[0] ?? '?')][0] ?? '?';
  const second = words.length > 1 ? ([...(words[words.length - 1] ?? '')][0] ?? '') : '';
  return (first + second).toUpperCase();
}

export function Avatar({ name, size = 28 }: { name: string; size?: number }) {
  return (
    <span
      className="ui-avatar"
      aria-hidden="true"
      style={{ width: size, height: size, fontSize: Math.round(size * 0.4) }}
    >
      {initialsOf(name)}
    </span>
  );
}

/* ------------------------------------------------------------------ Switch */

export interface SwitchProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'onChange'> {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  label: ReactNode;
  description?: ReactNode;
}

export function Switch({
  checked,
  onCheckedChange,
  label,
  description,
  disabled,
  ...rest
}: SwitchProps) {
  const id = useId();
  return (
    <div className={cx('ui-switch-row', disabled && 'is-disabled')}>
      <div className="ui-switch-row__text">
        <span id={`${id}-l`} className="ui-switch-row__label">
          {label}
        </span>
        {description ? (
          <span id={`${id}-d`} className="ui-switch-row__desc">
            {description}
          </span>
        ) : null}
      </div>
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        aria-labelledby={`${id}-l`}
        aria-describedby={description ? `${id}-d` : undefined}
        disabled={disabled}
        className="ui-switch"
        onClick={() => onCheckedChange(!checked)}
        {...rest}
      >
        <span className="ui-switch__thumb" />
      </button>
    </div>
  );
}

/* -------------------------------------------------------- SegmentedControl */

export interface SegmentedOption<T extends string> {
  value: T;
  label: ReactNode;
  /** Accessible name when `label` is an icon. */
  ariaLabel?: string;
}

export function SegmentedControl<T extends string>({
  value,
  options,
  onChange,
  label,
}: {
  value: T;
  options: readonly SegmentedOption<T>[];
  onChange: (value: T) => void;
  label: string;
}) {
  const move = (group: HTMLElement, dir: 1 | -1) => {
    const i = options.findIndex((o) => o.value === value);
    const nextIndex = (i + dir + options.length) % options.length;
    const next = options[nextIndex];
    if (!next) return;
    onChange(next.value);
    group.querySelectorAll<HTMLButtonElement>('[role="radio"]')[nextIndex]?.focus();
  };
  return (
    <div
      role="radiogroup"
      aria-label={label}
      className="ui-segmented"
      onKeyDown={(e) => {
        if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
          e.preventDefault();
          move(e.currentTarget, 1);
        } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
          e.preventDefault();
          move(e.currentTarget, -1);
        }
      }}
    >
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          aria-label={o.ariaLabel}
          tabIndex={o.value === value ? 0 : -1}
          className="ui-segmented__item"
          onClick={() => onChange(o.value)}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

/* --------------------------------------------------------------- TextField */

export interface TextFieldProps extends InputHTMLAttributes<HTMLInputElement> {
  label: ReactNode;
  hint?: ReactNode;
  error?: ReactNode;
}

export const TextField = forwardRef<HTMLInputElement, TextFieldProps>(function TextField(
  { label, hint, error, className, id: idProp, ...rest },
  ref,
) {
  const autoId = useId();
  const id = idProp ?? autoId;
  const describedBy = [hint ? `${id}-hint` : null, error ? `${id}-err` : null]
    .filter(Boolean)
    .join(' ');
  return (
    <div className={cx('ui-field', error ? 'has-error' : null, className)}>
      <label htmlFor={id} className="ui-field__label">
        {label}
      </label>
      <input
        ref={ref}
        id={id}
        className="ui-input"
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy || undefined}
        {...rest}
      />
      {hint ? (
        <span id={`${id}-hint`} className="ui-field__hint">
          {hint}
        </span>
      ) : null}
      {error ? (
        <span id={`${id}-err`} className="ui-field__error">
          {error}
        </span>
      ) : null}
    </div>
  );
});

/* ------------------------------------------------------------------ Banner */

export function Banner({
  tone = 'info',
  icon,
  children,
  actions,
  className,
  ...rest
}: {
  tone?: 'info' | 'warning' | 'danger' | 'success';
  icon?: ReactNode;
  children: ReactNode;
  actions?: ReactNode;
} & HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={cx('ui-banner', `ui-banner--${tone}`, className)} {...rest}>
      {icon ? (
        <span className="ui-banner__icon" aria-hidden="true">
          {icon}
        </span>
      ) : null}
      <div className="ui-banner__body">{children}</div>
      {actions ? <div className="ui-banner__actions">{actions}</div> : null}
    </div>
  );
}

/* ------------------------------------------------------------- Count badge */

export function Count({ value, label }: { value: number; label?: string }) {
  if (value <= 0) return null;
  return (
    <span className="ui-count" aria-label={label}>
      {value > 999 ? '999+' : value}
    </span>
  );
}

export function VisuallyHidden({ children }: { children: ReactNode }) {
  return <span className="ui-visually-hidden">{children}</span>;
}
