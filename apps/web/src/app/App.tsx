import { QueryClientProvider, useQueryClient } from '@tanstack/react-query';
import { lazy, Suspense, useEffect, useState } from 'react';
import {
  call,
  errorMessage,
  isApiError,
  onUnauthenticated,
  setCsrfToken,
  setSessionRefresher,
} from '../api/client';
import { connectionStore, startEventClient } from '../api/events';
import {
  applyServerEvent,
  createQueryClient,
  qk,
  resyncAll,
  useAccounts,
  usePreferences,
  useSession,
} from '../api/queries';
import { CommandsProvider } from '../features/commands/CommandsProvider';
import { MailApp } from '../features/layout/MailApp';
import { useStore } from '../lib/store';
import { postToShell } from '../lib/shell';
import { applyPreferences } from './appearance';
import { ErrorBoundary } from './ErrorBoundary';

const Onboarding = lazy(() => import('../features/settings/Onboarding'));

export function App() {
  const [qc] = useState(createQueryClient);
  return (
    <QueryClientProvider client={qc}>
      <ErrorBoundary region="app">
        <Bootstrap />
      </ErrorBoundary>
    </QueryClientProvider>
  );
}

function Bootstrap() {
  const qc = useQueryClient();
  const session = useSession();
  const status = useStore(connectionStore, (s) => s.status);
  const prefs = usePreferences();
  const hasSession = session.data !== undefined;

  useEffect(
    () =>
      onUnauthenticated(() => {
        connectionStore.set((s) => ({ ...s, status: 'signed-out' }));
      }),
    [],
  );

  useEffect(() => {
    if (session.data) setCsrfToken(session.data.csrfToken);
  }, [session.data]);

  useEffect(() => {
    setSessionRefresher(async () => {
      const s = await call('getSession');
      setCsrfToken(s.csrfToken);
      qc.setQueryData(qk.session, s);
    });
    return () => setSessionRefresher(null);
  }, [qc]);

  useEffect(() => {
    if (!hasSession) return;
    const client = startEventClient({
      onEvent: (ev) => applyServerEvent(qc, ev),
      onResync: () => resyncAll(qc),
      probeSession: async () => {
        try {
          await call('getSession');
          return true;
        } catch (e) {
          return !isApiError(e, 'unauthenticated');
        }
      },
    });
    return () => client.stop();
  }, [hasSession, qc]);

  useEffect(() => {
    if (prefs.data) return applyPreferences(prefs.data);
    return undefined;
  }, [prefs.data]);

  if (status === 'signed-out' || isApiError(session.error, 'unauthenticated')) return <SignedOut />;
  if (session.isPending) return <Splash />;
  if (session.error) {
    return (
      <FullScreenMessage
        title="Can’t reach the mail server"
        body={`${errorMessage(session.error)} It may still be starting. Nothing on this device was changed.`}
        action={{ label: 'Try again', run: () => void session.refetch() }}
      />
    );
  }
  return (
    <CommandsProvider>
      <Workspace />
    </CommandsProvider>
  );
}

function Workspace() {
  const accounts = useAccounts();
  useEffect(() => {
    if (accounts.isSuccess) postToShell({ type: 'ui_ready' });
  }, [accounts.isSuccess]);

  if (accounts.isPending) return <Splash />;
  if (accounts.data?.length === 0) {
    return (
      <Suspense fallback={<Splash />}>
        <Onboarding />
      </Suspense>
    );
  }
  return <MailApp />;
}

function Splash() {
  return <div className="splash" role="status" aria-busy="true" aria-label="Loading" />;
}

function SignedOut() {
  return (
    <FullScreenMessage
      title="You’re signed out"
      body="This device’s session ended or was revoked from another device. Your mail stays on the server; sign in again to continue."
      action={{ label: 'Reload', run: () => window.location.reload() }}
    />
  );
}

function FullScreenMessage({
  title,
  body,
  action,
}: {
  title: string;
  body: string;
  action: { label: string; run: () => void };
}) {
  return (
    <main className="fullscreen-message">
      <div className="fullscreen-message__card">
        <h1>{title}</h1>
        <p>{body}</p>
        <button type="button" className="ui-btn ui-btn--primary" onClick={action.run}>
          {action.label}
        </button>
      </div>
    </main>
  );
}
