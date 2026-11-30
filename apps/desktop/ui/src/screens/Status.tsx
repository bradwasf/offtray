import { Button, Spinner } from '@offtray/ui';
import { CircleAlert, CircleStop } from 'lucide-react';
import { useBackend } from '../components';
import type { Route, SetupState } from '../types';

/** Native loading and error states of the local server. */
export function Status({ state, go }: { state: SetupState; go: (r: Route) => void }) {
  const backend = useBackend();
  const host = state.host;
  const name = state.identity.name;

  if (host?.state === 'crashed') {
    return (
      <main className="page status" aria-labelledby="status-title">
        <CircleAlert size={32} className="status__icon status__icon--bad" aria-hidden="true" />
        <h1 id="status-title" tabIndex={-1}>
          {host.failure?.title ?? 'The server stopped'}
        </h1>
        <p className="status__message" role="alert">
          {host.failure?.message ?? 'The server on this Mac stopped unexpectedly.'}
        </p>
        <div className="actions actions--center">
          <Button variant="primary" onClick={() => void backend.host('start')}>
            Retry
          </Button>
          <Button onClick={() => void backend.showLogs()}>Show Logs</Button>
          <Button variant="ghost" onClick={() => go('servers')}>
            Servers…
          </Button>
        </div>
      </main>
    );
  }

  if (!host || host.state === 'stopped' || host.state === 'idle') {
    return (
      <main className="page status" aria-labelledby="status-title">
        <CircleStop size={32} className="status__icon" aria-hidden="true" />
        <h1 id="status-title" tabIndex={-1}>
          The server on this Mac is stopped
        </h1>
        <p className="status__message">Start it to sync mail and open {name}.</p>
        <div className="actions actions--center">
          <Button variant="primary" onClick={() => void backend.host('start')}>
            Start server
          </Button>
          <Button variant="ghost" onClick={() => go('servers')}>
            Servers…
          </Button>
        </div>
      </main>
    );
  }

  const text =
    host.state === 'restarting'
      ? `Restarting your server${host.restartInMs ? ` in ${Math.ceil(host.restartInMs / 1000)} s` : ''}…`
      : host.state === 'stopping'
        ? 'Stopping your server…'
        : host.state === 'running' && host.sessionReady
          ? `Opening ${name}…`
          : host.state === 'running'
            ? 'Signing in…'
            : 'Starting your server…';
  return (
    <main className="page status" aria-labelledby="status-title" aria-busy="true">
      <Spinner size={28} />
      <h1 id="status-title" tabIndex={-1} aria-live="polite">
        {text}
      </h1>
      <p className="status__message">
        {host.state === 'restarting'
          ? `It stopped unexpectedly; ${name} restarts it automatically.`
          : 'Unlocking your encrypted data with the key from your Keychain.'}
      </p>
    </main>
  );
}
