import { Banner, Button, TextField } from '@offtray/ui';
import { Check, Clock, Copy } from 'lucide-react';
import { type ComponentProps, type ReactNode, useEffect, useState } from 'react';
import { errorMessage, isApiError } from '../../api/client';
import { SERVER_BINARY } from '../../app/identity';
import { cleanCodeInput, formatCountdown } from '../../lib/codes';

/* --------------------------------------------------------------- countdown */

/** Whole seconds left until `deadline` (ms since epoch), ticking once a second; 0 when passed. */
export function useCountdown(deadline: number | null): number {
  const calc = () =>
    deadline === null ? 0 : Math.max(0, Math.ceil((deadline - Date.now()) / 1000));
  const [left, setLeft] = useState(calc);
  useEffect(() => {
    setLeft(calc());
    if (deadline === null) return;
    const t = setInterval(() => {
      const v = calc();
      setLeft(v);
      if (v <= 0) clearInterval(t);
    }, 1000);
    return () => clearInterval(t);
    // `calc` only reads `deadline`.
  }, [deadline]);
  return left;
}

/* ------------------------------------------------------------- auth errors */

export type CodeKind = 'setup' | 'pairing' | 'recovery' | 'passkey';

export interface AuthFailure {
  message: string;
  /** Rate limited until this time (ms since epoch). */
  lockedUntil: number | null;
  /** The server already has an owner (setup only). */
  alreadyClaimed?: boolean;
}

const WRONG: Record<CodeKind, string> = {
  setup: `That setup code didn’t match. Copy it again from the terminal where ${SERVER_BINARY} is running; if the server was restarted, it may have printed a new one.`,
  pairing:
    'That pairing code didn’t work. It may be mistyped, already used or expired. Create a new one on a device that’s signed in.',
  recovery: 'That recovery code didn’t work. It may be mistyped or already used.',
  passkey: 'That passkey isn’t registered on this server. Try another sign-in method.',
};

/** Calm, display-safe description of a failed sign-in or enrolment. Never echoes the code. */
export function describeAuthError(e: unknown, kind: CodeKind, now = Date.now()): AuthFailure {
  if (isApiError(e, 'rate_limited')) {
    const seconds = e.retryAfterSeconds ?? 60;
    return {
      message: 'Too many attempts, so sign-in is paused for a moment. This protects your server.',
      lockedUntil: now + seconds * 1000,
    };
  }
  if (isApiError(e, 'network'))
    return {
      message: 'Can’t reach the server. Check the connection and try again.',
      lockedUntil: null,
    };
  if (kind === 'setup' && (isApiError(e, 'conflict') || isApiError(e, 'precondition_failed')))
    return {
      message: 'This server has already been claimed. Sign in instead.',
      lockedUntil: null,
      alreadyClaimed: true,
    };
  if (
    isApiError(e, 'unauthenticated') ||
    isApiError(e, 'forbidden') ||
    isApiError(e, 'not_found') ||
    isApiError(e, 'validation_failed')
  )
    return { message: WRONG[kind], lockedUntil: null };
  return { message: errorMessage(e), lockedUntil: null };
}

/** Shown while sign-in is rate limited; counts down and disappears by itself. */
export function LockoutNotice({ until, onDone }: { until: number; onDone?: () => void }) {
  const left = useCountdown(until);
  useEffect(() => {
    if (left === 0) onDone?.();
  }, [left, onDone]);
  if (left === 0) return null;
  return (
    <Banner tone="warning" icon={<Clock />} className="lockout" data-testid="lockout">
      <strong>Too many attempts.</strong> You can try again in{' '}
      <span className="lockout__time" aria-hidden="true">
        {formatCountdown(left)}
      </span>
      <span className="ui-visually-hidden">
        {left > 60 ? `${Math.ceil(left / 60)} minutes` : 'less than a minute'}
      </span>
      . This protects your server from guessing.
    </Banner>
  );
}

/* --------------------------------------------------------------- code field */

/**
 * Input for one-time codes. Upper-cases as you type, keeps only letters,
 * digits and group separators, and never autocompletes or stores the value.
 */
export function CodeField({
  value,
  onChange,
  oneTime,
  ...rest
}: Omit<ComponentProps<typeof TextField>, 'onChange' | 'value'> & {
  value: string;
  onChange: (v: string) => void;
  /** Offer the platform's one-time-code autofill (pairing codes). */
  oneTime?: boolean;
}) {
  return (
    <TextField
      {...rest}
      className="code-field"
      value={value}
      onChange={(e) => onChange(cleanCodeInput(e.target.value))}
      autoComplete={oneTime ? 'one-time-code' : 'off'}
      autoCapitalize="characters"
      autoCorrect="off"
      spellCheck={false}
      inputMode="text"
      data-1p-ignore=""
      data-lpignore="true"
    />
  );
}

/* ---------------------------------------------------------- copy / command */

export function useCopy(): [boolean, (text: string) => Promise<boolean>] {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1800);
    return () => clearTimeout(t);
  }, [copied]);
  const copy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      return true;
    } catch {
      return false;
    }
  };
  return [copied, copy];
}

export function CopyButton({
  text,
  label = 'Copy',
  size = 'sm',
  variant = 'secondary',
}: {
  text: string;
  label?: string;
  size?: 'sm' | 'md';
  variant?: 'secondary' | 'ghost';
}) {
  const [copied, copy] = useCopy();
  return (
    <Button
      size={size}
      variant={variant}
      icon={copied ? <Check /> : <Copy />}
      onClick={() => void copy(text)}
    >
      {copied ? 'Copied' : label}
      <span className="ui-visually-hidden" role="status">
        {copied ? 'Copied to the clipboard' : ''}
      </span>
    </Button>
  );
}

/** A command the owner runs themselves, with a copy button. */
export function CommandBlock({ command, label }: { command: string; label: string }) {
  return (
    <div className="command-block">
      <code aria-label={label}>{command}</code>
      <CopyButton text={command} variant="ghost" label="Copy" />
    </div>
  );
}

export function Note({
  children,
  tone = 'info',
  icon,
}: {
  children: ReactNode;
  tone?: 'info' | 'warning' | 'success';
  icon?: ReactNode;
}) {
  return (
    <div className={`note note--${tone}`}>
      {icon ? (
        <span className="note__icon" aria-hidden="true">
          {icon}
        </span>
      ) : null}
      <div className="note__body">{children}</div>
    </div>
  );
}
