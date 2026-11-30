import { Button, IconButton } from '@offtray/ui';
import { Check, ChevronLeft, ChevronRight, Copy } from 'lucide-react';
import {
  createContext,
  useContext,
  useEffect,
  useId,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import type { Backend } from './api';
import type { HostStatus } from './types';

export const BackendContext = createContext<Backend | null>(null);

export function useBackend(): Backend {
  const b = useContext(BackendContext);
  if (!b) throw new Error('BackendContext missing');
  return b;
}

/** The product mark: host core, faint orbit ring, sync arc (from the app icon). */
export function Mark({ size = 48 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" aria-hidden="true" className="mark">
      <rect width="64" height="64" rx="15" className="mark__bg" />
      <circle cx="32" cy="32" r="15.6" fill="none" className="mark__ring" strokeWidth="2.8" />
      <path
        d="M 16.59 29.56 A 15.6 15.6 0 0 1 43.7 21.68"
        fill="none"
        className="mark__arc"
        strokeWidth="2.8"
        strokeLinecap="round"
      />
      <circle cx="32" cy="32" r="5.8" className="mark__core" />
    </svg>
  );
}

/** Window chrome: the drag strip under the traffic lights, a back button,
 * and the section tabs once something is set up. */
export function TitleBar({
  onBack,
  backLabel = 'Back',
  tabs,
}: {
  onBack?: () => void;
  backLabel?: string;
  tabs?: ReactNode;
}) {
  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="titlebar__left" data-tauri-drag-region>
        {onBack ? (
          <button type="button" className="titlebar__back" onClick={onBack}>
            <ChevronLeft size={16} aria-hidden="true" />
            {backLabel}
          </button>
        ) : null}
      </div>
      <div className="titlebar__right">{tabs}</div>
    </header>
  );
}

export function Page({
  title,
  lead,
  children,
  wide,
  labelledBy,
}: {
  title: ReactNode;
  lead?: ReactNode;
  children: ReactNode;
  wide?: boolean;
  labelledBy?: string;
}) {
  const autoId = useId();
  const id = labelledBy ?? autoId;
  const ref = useRef<HTMLHeadingElement>(null);
  // Move focus to the heading when a screen opens, so screen readers and
  // keyboard users start at the top of the new screen.
  useEffect(() => {
    ref.current?.focus({ preventScroll: true });
  }, []);
  return (
    <main className={wide ? 'page page--wide' : 'page'} aria-labelledby={id}>
      <h1 id={id} className="page__title" tabIndex={-1} ref={ref}>
        {title}
      </h1>
      {lead ? <p className="page__lead">{lead}</p> : null}
      {children}
    </main>
  );
}

export function ChoiceCard({
  icon,
  title,
  description,
  onSelect,
  tag,
}: {
  icon: ReactNode;
  title: string;
  description: ReactNode;
  onSelect: () => void;
  tag?: string;
}) {
  return (
    <button type="button" className="choice" onClick={onSelect}>
      <span className="choice__icon" aria-hidden="true">
        {icon}
      </span>
      <span className="choice__text">
        <span className="choice__title">
          {title}
          {tag ? <span className="tag">{tag}</span> : null}
        </span>
        <span className="choice__desc">{description}</span>
      </span>
      <ChevronRight className="choice__chevron" size={16} aria-hidden="true" />
    </button>
  );
}

export type StepState = 'pending' | 'active' | 'done' | 'failed';

export function Steps({ steps }: { steps: { label: string; state: StepState }[] }) {
  return (
    <ol className="steps" aria-label="Progress">
      {steps.map((s) => (
        <li key={s.label} className={`steps__item is-${s.state}`}>
          <span className="steps__dot" aria-hidden="true">
            {s.state === 'done' ? <Check size={12} strokeWidth={3} /> : null}
          </span>
          <span>{s.label}</span>
          <span className="ui-visually-hidden">
            {s.state === 'done'
              ? ' (done)'
              : s.state === 'active'
                ? ' (in progress)'
                : s.state === 'failed'
                  ? ' (failed)'
                  : ''}
          </span>
        </li>
      ))}
    </ol>
  );
}

export function hostLabel(h: HostStatus | null): {
  text: string;
  tone: 'ok' | 'busy' | 'off' | 'bad';
} {
  if (!h) return { text: 'Not set up', tone: 'off' };
  switch (h.state) {
    case 'running':
      return h.sessionReady
        ? { text: 'Running', tone: 'ok' }
        : { text: 'Signing in', tone: 'busy' };
    case 'starting':
      return { text: 'Starting', tone: 'busy' };
    case 'restarting':
      return { text: 'Restarting', tone: 'busy' };
    case 'stopping':
      return { text: 'Stopping', tone: 'busy' };
    case 'crashed':
      return { text: 'Stopped with an error', tone: 'bad' };
    default:
      return { text: 'Stopped', tone: 'off' };
  }
}

export function StatusPill({ status }: { status: HostStatus | null }) {
  const { text, tone } = hostLabel(status);
  return (
    <span className={`pill pill--${tone}`}>
      <span className="pill__dot" aria-hidden="true" />
      {text}
    </span>
  );
}

/** A command the owner can copy. Only for things that exist. */
export function CopyCommand({ command, label }: { command: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="command">
      <code aria-label={label}>{command}</code>
      <IconButton
        label={copied ? 'Copied' : `Copy: ${label}`}
        size="sm"
        tooltip="top"
        onClick={() => {
          void navigator.clipboard?.writeText(command).then(
            () => {
              setCopied(true);
              setTimeout(() => setCopied(false), 1600);
            },
            () => setCopied(false),
          );
        }}
      >
        {copied ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
      </IconButton>
    </div>
  );
}

/** Accessible modal dialog: labelled, focus moved in and restored, Escape closes. */
export function Dialog({
  title,
  children,
  actions,
  onClose,
  tone,
}: {
  title: string;
  children: ReactNode;
  actions: ReactNode;
  onClose: () => void;
  tone?: 'danger';
}) {
  const id = useId();
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    // The safe default action (marked data-autofocus) gets focus, not
    // whatever comes first in document order.
    const first =
      ref.current?.querySelector<HTMLElement>('[data-autofocus]') ??
      ref.current?.querySelector<HTMLElement>('button, input');
    first?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
      if (e.key === 'Tab' && ref.current) {
        const items = [
          ...ref.current.querySelectorAll<HTMLElement>('button, input, [tabindex="0"]'),
        ].filter((el) => !el.hasAttribute('disabled'));
        const firstEl = items[0];
        const lastEl = items[items.length - 1];
        if (!firstEl || !lastEl) return;
        if (e.shiftKey && document.activeElement === firstEl) {
          e.preventDefault();
          lastEl.focus();
        } else if (!e.shiftKey && document.activeElement === lastEl) {
          e.preventDefault();
          firstEl.focus();
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      previous?.focus?.();
    };
  }, [onClose]);
  return (
    <div className="scrim" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-t`}
        className={tone === 'danger' ? 'dialog dialog--danger' : 'dialog'}
      >
        <h2 id={`${id}-t`} className="dialog__title">
          {title}
        </h2>
        <div className="dialog__body">{children}</div>
        <div className="dialog__actions">{actions}</div>
      </div>
    </div>
  );
}

export function Section({
  title,
  children,
  aside,
}: {
  title: string;
  children: ReactNode;
  aside?: ReactNode;
}) {
  const id = useId();
  return (
    <section className="section" aria-labelledby={id}>
      <div className="section__head">
        <h2 id={id} className="section__title">
          {title}
        </h2>
        {aside}
      </div>
      <div className="section__card">{children}</div>
    </section>
  );
}

export function Row({
  label,
  children,
  hint,
}: {
  label: ReactNode;
  children: ReactNode;
  hint?: ReactNode;
}) {
  return (
    <div className="row">
      <div className="row__text">
        <span className="row__label">{label}</span>
        {hint ? <span className="row__hint">{hint}</span> : null}
      </div>
      <div className="row__value">{children}</div>
    </div>
  );
}

export { Button };
