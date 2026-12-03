import { CloudOff, LoaderCircle, WifiOff } from 'lucide-react';
import { connectionStore } from '../../api/events';
import { useStore } from '../../lib/store';
import { liveDraftStore } from '../../state/unsent';

/**
 * The connection state where the sidebar (and its status line) is hidden:
 * phones, tablets in portrait, an unfolded foldable. Shown only while the
 * server can't be reached, with a word about an open message that isn't
 * saved on the server yet.
 */
export function ConnectionBar() {
  const status = useStore(connectionStore, (s) => s.status);
  const unsaved = useStore(liveDraftStore, (d) => d?.unsaved === true);
  if (status !== 'reconnecting' && status !== 'stale' && status !== 'disconnected') return null;
  const icon =
    status === 'reconnecting' ? (
      <LoaderCircle className="spin" />
    ) : status === 'disconnected' ? (
      <WifiOff />
    ) : (
      <CloudOff />
    );
  const label =
    status === 'reconnecting'
      ? 'Reconnecting…'
      : status === 'disconnected'
        ? 'Offline · showing saved mail'
        : 'Can’t reach the server · showing saved mail';
  return (
    <div className="connection-bar" role="status" aria-live="polite" data-status={status}>
      <span aria-hidden="true">{icon}</span>
      <span>
        {label}
        {unsaved ? ' · your message isn’t saved yet' : ''}
      </span>
    </div>
  );
}
