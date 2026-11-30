import { Button, Spinner } from '@offtray/ui';
import {
  CloudOff,
  MonitorSmartphone,
  PlugZap,
  ServerCrash,
  ShieldQuestion,
  WifiOff,
  type LucideIcon,
} from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { isMacShell } from '../lib/shell';
import type { BootState } from './boot';
import { CLIENT_API_VERSION, PRODUCT_NAME, SERVER_BINARY } from './identity';

/*
 * Screens shown before the app can load anything else. They live in the main
 * bundle on purpose: when the server is unreachable, a lazy chunk can't load.
 */

export function Splash() {
  return <div className="splash" role="status" aria-busy="true" aria-label="Loading" />;
}

/** The product name set in type: no logo, just a consistent treatment. */
export function Wordmark({ size = 'md' }: { size?: 'sm' | 'md' | 'lg' }) {
  return (
    <span className={`wordmark wordmark--${size}`}>
      <span aria-hidden="true">
        {PRODUCT_NAME.toLowerCase()}
        <span className="wordmark__dot" />
      </span>
      <span className="ui-visually-hidden">{PRODUCT_NAME}</span>
    </span>
  );
}

/**
 * Full-window frame for boot, sign-in and setup screens. In the desktop app
 * the top 28px is the window's drag strip and stays free of controls.
 */
export function ScreenFrame({
  children,
  className,
  wide,
  label,
}: {
  children: ReactNode;
  className?: string;
  wide?: boolean;
  label?: string;
}) {
  return (
    <div className={['screen', wide ? 'screen--wide' : '', className ?? ''].join(' ')}>
      {isMacShell() ? (
        <div className="drag-strip" data-tauri-drag-region="" aria-hidden="true" />
      ) : null}
      <header className="screen__top">
        <Wordmark />
      </header>
      <main className="screen__main" aria-label={label}>
        {children}
      </main>
    </div>
  );
}

type MessageState = Extract<
  BootState,
  {
    kind:
      | 'offline'
      | 'unreachable'
      | 'server-error'
      | 'foreign'
      | 'incompatible'
      | 'desktop-signed-out';
  }
>;

interface Copy {
  icon: LucideIcon;
  title: string;
  body: ReactNode;
  checks?: ReactNode[];
  /** Retry automatically with backoff. */
  autoRetry?: boolean;
  action: string;
}

function copyFor(state: MessageState, origin: string): Copy {
  const address = <code className="inline-code">{origin}</code>;
  switch (state.kind) {
    case 'offline':
      return {
        icon: WifiOff,
        title: 'This device is offline',
        body: (
          <>
            It isn’t connected to a network, so it can’t reach your {PRODUCT_NAME} server at{' '}
            {address}. It will try again as soon as you’re back online.
          </>
        ),
        action: 'Try again',
      };
    case 'unreachable':
      return {
        icon: CloudOff,
        title: `Can’t reach your ${PRODUCT_NAME} server`,
        body: (
          <>
            Nothing answered at {address}. The server may be stopped or still starting, or this
            device may not be on the network it’s reachable from.
          </>
        ),
        checks: [
          <>
            Is <code className="inline-code">{SERVER_BINARY}</code> running? Its terminal shows the
            address it listens on.
          </>,
          <>
            Reaching it remotely? Make sure this device is connected to the same private network,
            for example Tailscale.
          </>,
          <>Using a different address than usual? It must be registered on the server first.</>,
        ],
        autoRetry: true,
        action: 'Try again',
      };
    case 'server-error':
      return {
        icon: ServerCrash,
        title: `${PRODUCT_NAME} couldn’t answer`,
        body: (
          <>
            The server at {address} is there but couldn’t complete the request
            {state.status ? ` (error ${state.status})` : ''}. It may still be starting up; its
            terminal or log will say more.
          </>
        ),
        autoRetry: true,
        action: 'Try again',
      };
    case 'foreign':
      return {
        icon: ShieldQuestion,
        title: `This isn’t an ${PRODUCT_NAME} server`,
        body: (
          <>
            Something answered at {address}, but it isn’t {PRODUCT_NAME}. Nothing was sent to it.
          </>
        ),
        checks: [
          <>Check the address and port you opened.</>,
          <>
            Behind a reverse proxy? Make sure it forwards to{' '}
            <code className="inline-code">{SERVER_BINARY}</code> and passes paths through unchanged.
          </>,
        ],
        action: 'Check again',
      };
    case 'incompatible':
      return {
        icon: PlugZap,
        title: 'The server and this app don’t match',
        body: (
          <>
            The server at {address}
            {state.serverVersion ? ` runs ${PRODUCT_NAME} ${state.serverVersion} and` : ''} speaks
            API {state.serverApiVersion ?? 'an earlier version'}; this app speaks{' '}
            {CLIENT_API_VERSION}. Update both to the same release. Nothing was changed.
          </>
        ),
        action: 'Check again',
      };
    case 'desktop-signed-out':
      return {
        icon: MonitorSmartphone,
        title: 'This window isn’t signed in',
        body:
          state.meta.setup === 'needs_owner' && !isMacShell() ? (
            <>
              This server is run by the {PRODUCT_NAME} desktop app. Finish setting it up there; you
              can add this browser afterwards from Settings › Devices &amp; security.
            </>
          ) : (
            <>
              The {PRODUCT_NAME} desktop app signs its own window in. Quit and reopen the app; your
              mail and settings are safe.
            </>
          ),
        action: 'Reload',
      };
  }
}

const RETRY_STEPS = [5, 10, 20, 30];

export function BootMessage({
  state,
  onRetry,
}: {
  state: MessageState;
  onRetry: () => Promise<void> | void;
}) {
  const origin = typeof location !== 'undefined' ? location.origin : '';
  const copy = copyFor(state, origin);
  const [attempt, setAttempt] = useState(0);
  const [left, setLeft] = useState<number | null>(null);
  const [checking, setChecking] = useState(false);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const retryRef = useRef(onRetry);
  retryRef.current = onRetry;
  const Icon = copy.icon;

  const retry = async () => {
    setChecking(true);
    try {
      await retryRef.current();
    } finally {
      setChecking(false);
    }
  };

  useEffect(() => {
    titleRef.current?.focus();
  }, [state.kind]);

  // Gentle automatic retries while the server may be starting.
  useEffect(() => {
    if (!copy.autoRetry) return;
    const wait = RETRY_STEPS[Math.min(attempt, RETRY_STEPS.length - 1)] ?? 30;
    const due = Date.now() + wait * 1000;
    setLeft(wait);
    const tick = setInterval(() => {
      const s = Math.ceil((due - Date.now()) / 1000);
      if (s <= 0) {
        clearInterval(tick);
        setLeft(null);
        void retry().then(() => setAttempt((a) => a + 1));
      } else setLeft(s);
    }, 1000);
    return () => clearInterval(tick);
    // `retry` reads the latest callback through a ref.
  }, [copy.autoRetry, attempt]);

  useEffect(() => {
    if (state.kind !== 'offline') return;
    const online = () => void retry();
    window.addEventListener('online', online);
    return () => window.removeEventListener('online', online);
  }, [state.kind]);

  return (
    <ScreenFrame className="boot-message" label={copy.title}>
      <div className="boot-card">
        <span className={`boot-card__icon boot-card__icon--${state.kind}`} aria-hidden="true">
          <Icon />
        </span>
        <h1 className="boot-card__title" tabIndex={-1} ref={titleRef}>
          {copy.title}
        </h1>
        <p className="boot-card__body">{copy.body}</p>
        {copy.checks ? (
          <ul className="boot-card__checks" aria-label="Things to check">
            {copy.checks.map((c, i) => (
              <li key={i}>{c}</li>
            ))}
          </ul>
        ) : null}
        <div className="boot-card__actions">
          <Button
            variant="primary"
            disabled={checking}
            aria-busy={checking || undefined}
            onClick={() => (state.kind === 'desktop-signed-out' ? location.reload() : void retry())}
          >
            {checking ? <Spinner size={12} /> : null}
            {checking ? 'Checking…' : copy.action}
          </Button>
          {copy.autoRetry && left !== null && !checking ? (
            <span className="boot-card__retry">Trying again automatically in {left} s</span>
          ) : null}
        </div>
      </div>
    </ScreenFrame>
  );
}
