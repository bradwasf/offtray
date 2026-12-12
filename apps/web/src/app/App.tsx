import type { ServerMeta, SessionInfo } from '@offtray/contracts';
import { QueryClientProvider, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Component,
  lazy,
  type ReactNode,
  Suspense,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';
import { call, isApiError, onUnauthenticated, setCsrfToken } from '../api/client';
import { connectionStore, startEventClient } from '../api/events';
import {
  applyServerEvent,
  createQueryClient,
  qk,
  resyncAll,
  useAccounts,
  usePreferences,
} from '../api/queries';
import { CommandsProvider } from '../features/commands/CommandsProvider';
import { MailApp } from '../features/layout/MailApp';
import { postToShell } from '../lib/shell';
import { clearSessionCaches } from '../pwa/caches';
import { UpdateBanner } from '../pwa/UpdateBanner';
import { noteServerVersion } from '../pwa/updates';
import { useStore } from '../lib/store';
import { closeCompose, setUi } from '../state/app';
import { preserveLiveDraft } from '../state/unsent';
import { applyPreferences } from './appearance';
import { type BootState, fetchMeta, loadBoot } from './boot';
import { BootMessage, Splash } from './BootScreens';
import { ErrorBoundary } from './ErrorBoundary';
import { PRODUCT_NAME } from './identity';

const SignIn = lazy(() => import('../features/auth/SignIn'));
const Setup = lazy(() => import('../features/setup/Setup'));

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

const TITLES: Partial<Record<BootState['kind'], string>> = {
  setup: `Set up ${PRODUCT_NAME}`,
  'sign-in': `Sign in · ${PRODUCT_NAME}`,
};

/**
 * Boot and sign-in state machine: `getMeta` + `getSession` decide between the
 * error screens, first-run setup, sign-in and the app (see boot.ts). A 401 on
 * any session route or a `session_ended` event returns to sign-in, keeping an
 * open message's text in memory.
 */
function Bootstrap() {
  const qc = useQueryClient();
  const [state, setState] = useState<BootState>({ kind: 'loading' });
  const stateRef = useRef(state);
  stateRef.current = state;
  const generation = useRef(0);
  const connection = useStore(connectionStore, (s) => s.status);

  const enter = useCallback(
    (next: BootState) => {
      if ('meta' in next) noteServerVersion(next.meta.serverVersion);
      if (next.kind === 'signed-in') {
        setCsrfToken(next.session.csrfToken);
        qc.setQueryData(qk.session, next.session);
        connectionStore.set((s) => ({ ...s, status: 'connecting', attempt: 0, retryAt: null }));
      }
      setState(next);
    },
    [qc],
  );

  const load = useCallback(
    async (opts: { sessionEnded?: boolean } = {}) => {
      const id = (generation.current += 1);
      const next = await loadBoot(opts);
      if (id === generation.current) enter(next);
    },
    [enter],
  );

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    document.title = TITLES[state.kind] ?? PRODUCT_NAME;
  }, [state.kind]);

  const endSession = useCallback(() => {
    const s = stateRef.current;
    if (s.kind !== 'signed-in') return;
    generation.current += 1;
    // Keep what's being typed, then leave everything that shows mail.
    preserveLiveDraft();
    closeCompose();
    setUi({
      settings: null,
      reauthAccountId: null,
      palette: false,
      shortcuts: false,
      picker: null,
      folderEdit: null,
      routeRule: null,
    });
    setCsrfToken(null);
    setState({ kind: 'sign-in', meta: s.meta, sessionEnded: true });
    // Mail must not linger in memory once the session is gone, nor in any cache.
    queueMicrotask(() => qc.clear());
    void clearSessionCaches();
    // Sign-in methods may have changed (e.g. a passkey removed elsewhere).
    void fetchMeta().then((m) => {
      if (m.kind !== 'ok') return;
      setState((cur) => (cur.kind === 'sign-in' ? { ...cur, meta: m.meta } : cur));
    });
  }, [qc]);

  useEffect(() => onUnauthenticated(endSession), [endSession]);
  useEffect(() => {
    if (connection === 'signed-out') endSession();
  }, [connection, endSession]);

  const signedIn = useCallback(
    (session: SessionInfo, meta: ServerMeta) => {
      generation.current += 1;
      qc.clear();
      enter({ kind: 'signed-in', meta: { ...meta, setup: 'ready' }, session });
    },
    [qc, enter],
  );

  switch (state.kind) {
    case 'loading':
      return <Splash />;
    case 'offline':
    case 'unreachable':
    case 'server-error':
    case 'foreign':
    case 'incompatible':
    case 'desktop-signed-out':
      return <BootMessage state={state} onRetry={() => load()} />;
    case 'setup':
      return (
        <Lazy onRetry={() => void load()}>
          <Setup meta={state.meta} session={null} onSignedIn={(s) => signedIn(s, state.meta)} />
          <UpdateBanner />
        </Lazy>
      );
    case 'sign-in':
      return (
        <Lazy onRetry={() => void load()}>
          <SignIn
            meta={state.meta}
            sessionEnded={state.sessionEnded}
            onSignedIn={(s) => signedIn(s, state.meta)}
          />
          <UpdateBanner />
        </Lazy>
      );
    case 'signed-in':
      return <SignedIn key={state.session.sessionId} meta={state.meta} session={state.session} />;
  }
}

/** Lazy chunks come from the same server: if it went away, say so instead of failing blank. */
function Lazy({ children, onRetry }: { children: ReactNode; onRetry: () => void }) {
  return (
    <ChunkBoundary onRetry={onRetry}>
      <Suspense fallback={<Splash />}>{children}</Suspense>
    </ChunkBoundary>
  );
}

class ChunkBoundary extends Component<
  { onRetry: () => void; children: ReactNode },
  { failed: boolean }
> {
  override state = { failed: false };
  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }
  override componentDidCatch(): void {
    // Silent: nothing about the failure is worth logging, and it must not include content.
  }
  override render(): ReactNode {
    if (!this.state.failed) return this.props.children;
    return (
      <BootMessage
        state={{ kind: 'unreachable' }}
        onRetry={() => {
          this.setState({ failed: false });
          this.props.onRetry();
        }}
      />
    );
  }
}

function SignedIn({ meta, session }: { meta: ServerMeta; session: SessionInfo }) {
  const qc = useQueryClient();
  const prefs = usePreferences();

  useEffect(() => {
    const client = startEventClient({
      onEvent: (ev) => {
        // Every (re)connection says which server version answers: after the
        // server was updated, this window offers to reload.
        if (ev.type === 'hello') noteServerVersion(ev.serverVersion);
        applyServerEvent(qc, ev);
      },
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
  }, [qc]);

  useEffect(() => {
    if (prefs.data) return applyPreferences(prefs.data);
    return undefined;
  }, [prefs.data]);

  return <Workspace meta={meta} session={session} />;
}

function Workspace({ meta, session }: { meta: ServerMeta; session: SessionInfo }) {
  const accounts = useAccounts();
  // A headless server has no desktop app to fall back on: until recovery codes
  // exist, setup continues (also when demo accounts were created at start).
  const headless = session.mode === 'headless';
  const recovery = useQuery({
    queryKey: qk.recovery,
    enabled: headless,
    queryFn: () => call('getRecoveryStatus'),
  });
  // Once shown, the setup flow stays until the owner finishes it, even after an account exists.
  const [wizard, setWizard] = useState<boolean | null>(null);
  const recoveryKnown = !headless || recovery.isSuccess || recovery.isError;

  useEffect(() => {
    if (accounts.isSuccess) postToShell({ type: 'ui_ready' });
    if (accounts.isSuccess && recoveryKnown && wizard === null)
      setWizard(
        accounts.data.length === 0 ||
          (headless && (recovery.data?.generatedAt ?? null) === null && recovery.isSuccess),
      );
  }, [
    accounts.isSuccess,
    accounts.data,
    wizard,
    recoveryKnown,
    headless,
    recovery.data,
    recovery.isSuccess,
  ]);

  if (accounts.isError && !accounts.data) {
    return (
      <BootMessage
        state={{
          kind: 'server-error',
          status: isApiError(accounts.error) ? accounts.error.status : 0,
        }}
        onRetry={() => void accounts.refetch()}
      />
    );
  }
  if (accounts.isPending || wizard === null) return <Splash />;
  if (wizard || accounts.data?.length === 0) {
    return (
      <Lazy onRetry={() => window.location.reload()}>
        <Setup meta={meta} session={session} onFinish={() => setWizard(false)} />
      </Lazy>
    );
  }
  return (
    <CommandsProvider>
      <MailApp />
    </CommandsProvider>
  );
}
