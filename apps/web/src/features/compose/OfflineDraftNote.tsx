import { CloudOff } from 'lucide-react';
import { connectionStore } from '../../api/events';
import { useStore } from '../../lib/store';

/**
 * Inside the composer while the server can't be reached and the text has
 * changes the server hasn't saved. The text stays in this window (memory only,
 * never browser storage) and is saved once the connection is back; a reload
 * or closing the window now would lose it, so the warning says so.
 */
export function OfflineDraftNote({ unsaved }: { unsaved: boolean }) {
  const status = useStore(connectionStore, (s) => s.status);
  const offline = status === 'reconnecting' || status === 'stale' || status === 'disconnected';
  if (!offline || !unsaved) return null;
  return (
    <p className="composer__offline" role="status">
      <CloudOff aria-hidden="true" />
      <span>
        Not connected to the server: this message isn’t saved yet. Keep this window open; it saves
        as soon as the connection is back.
      </span>
    </p>
  );
}
