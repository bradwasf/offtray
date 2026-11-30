import { Kbd } from '@offtray/ui';
import { X } from 'lucide-react';
import { useEffect, useState } from 'react';
import { cx } from '../../lib/cx';
import { dismissToast, pauseToasts, type Toast, useToasts } from '../../state/toasts';

function Countdown({ until }: { until: number }) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(t);
  }, []);
  const s = Math.max(0, Math.ceil((until - now) / 1000));
  return (
    <span className="toast__countdown" aria-hidden="true">
      {s}s
    </span>
  );
}

function ToastView({ t }: { t: Toast }) {
  return (
    <div
      className={cx('toast', `toast--${t.tone}`)}
      role={t.tone === 'danger' ? 'alert' : undefined}
      data-testid="toast"
    >
      <span className="toast__message">{t.message}</span>
      {t.countdownUntil ? <Countdown until={t.countdownUntil} /> : null}
      {t.action ? (
        <button
          type="button"
          className="toast__action"
          onClick={() => {
            dismissToast(t.id);
            void t.action?.run();
          }}
        >
          {t.action.label}
          {t.action.shortcut ? <Kbd>{t.action.shortcut}</Kbd> : null}
        </button>
      ) : null}
      <button
        type="button"
        className="toast__close"
        aria-label="Dismiss"
        onClick={() => dismissToast(t.id)}
      >
        <X />
      </button>
    </div>
  );
}

/** Polite live region; hovering or focusing pauses auto-dismiss. */
export function Toasts() {
  const toasts = useToasts();
  return (
    <section
      className="toasts"
      aria-label="Notifications"
      aria-live="polite"
      onPointerEnter={() => pauseToasts(true)}
      onPointerLeave={() => pauseToasts(false)}
      onFocus={() => pauseToasts(true)}
      onBlur={() => pauseToasts(false)}
    >
      {toasts.map((t) => (
        <ToastView key={t.id} t={t} />
      ))}
    </section>
  );
}
