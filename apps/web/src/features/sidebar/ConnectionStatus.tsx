import { CloudOff, LoaderCircle, RefreshCw, TriangleExclamationPoint, WifiOff } from 'lucide-react';
import { useEffect, useState } from 'react';
import { type ConnectionStatus as Status, connectionStore } from '../../api/events';
import { useStore } from '../../lib/store';

const LABEL: Record<Status, string> = {
  connecting: 'Connecting…',
  connected: 'Connected',
  reconnecting: 'Reconnecting…',
  stale: 'Can’t reach the server',
  disconnected: 'Offline',
  'signed-out': 'Signed out',
};

function ago(ms: number): string {
  const s = Math.round(ms / 1000);
  if (s < 60) return 'just now';
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min ago`;
  return `${Math.round(m / 60)} h ago`;
}

/** Unobtrusive: silent while connected, a single calm line otherwise. Announced politely to screen readers. */
export function ConnectionStatus() {
  const { status, lastConnectedAt } = useStore(connectionStore, (s) => s);
  const [, tick] = useState(0);
  useEffect(() => {
    if (status === 'connected') return;
    const t = setInterval(() => tick((n) => n + 1), 15_000);
    return () => clearInterval(t);
  }, [status]);

  const visible = status !== 'connected' && status !== 'connecting';
  const icon =
    status === 'reconnecting' ? (
      <LoaderCircle className="spin" />
    ) : status === 'disconnected' ? (
      <WifiOff />
    ) : status === 'stale' ? (
      <CloudOff />
    ) : status === 'signed-out' ? (
      <TriangleExclamationPoint />
    ) : (
      <RefreshCw />
    );
  const detail =
    (status === 'stale' || status === 'disconnected') && lastConnectedAt
      ? `Showing mail as of ${ago(Date.now() - lastConnectedAt)}`
      : null;

  return (
    <div className="connection" role="status" aria-live="polite" data-status={status}>
      {visible ? (
        <>
          <span className="connection__icon" aria-hidden="true">
            {icon}
          </span>
          <span className="connection__text">
            <span className="connection__label">{LABEL[status]}</span>
            {detail ? <span className="connection__detail">{detail}</span> : null}
          </span>
        </>
      ) : null}
    </div>
  );
}
