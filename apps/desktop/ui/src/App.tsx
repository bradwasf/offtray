import { Spinner } from '@offtray/ui';
import { useCallback, useEffect, useState } from 'react';
import { TitleBar, useBackend } from './components';
import { Guide } from './screens/Guide';
import { LocalSetup } from './screens/LocalSetup';
import { RemoteSetup } from './screens/RemoteSetup';
import { Servers } from './screens/Servers';
import { SettingsScreen } from './screens/SettingsScreen';
import { Status } from './screens/Status';
import { Welcome } from './screens/Welcome';
import type { Route, SetupState } from './types';

const ROUTES: readonly Route[] = [
  'welcome',
  'local',
  'remote',
  'guide',
  'servers',
  'settings',
  'status',
];

export function isRoute(v: unknown): v is Route {
  return typeof v === 'string' && (ROUTES as readonly string[]).includes(v);
}

/** The first screen for a state: set-up flows when nothing is set up. */
export function initialRoute(s: SetupState): Route {
  if (isRoute(s.route)) return s.route;
  if (s.connections.length === 0) return 'welcome';
  const active = s.connections.find((c) => c.active);
  if (active?.kind === 'local' && s.host && !s.host.sessionReady) return 'status';
  return 'servers';
}

const BACK: Partial<Record<Route, Route>> = {
  local: 'welcome',
  remote: 'welcome',
  guide: 'welcome',
};

export function App() {
  const backend = useBackend();
  const [state, setState] = useState<SetupState | null>(null);
  const [route, setRoute] = useState<Route>('welcome');
  const [history, setHistory] = useState<Route[]>([]);

  const go = useCallback((next: Route) => {
    setRoute((current) => {
      setHistory((h) => [...h, current]);
      return next;
    });
  }, []);

  useEffect(() => {
    let alive = true;
    void backend.state().then((s) => {
      if (!alive) return;
      setState(s);
      setRoute(initialRoute(s));
    });
    const offState = backend.onState((s) => setState((prev) => (prev ? { ...s, route: null } : s)));
    const offHost = backend.onHostStatus((h) =>
      setState((prev) => (prev ? { ...prev, host: h } : prev)),
    );
    const offNav = backend.onNavigate((r) => {
      if (isRoute(r)) setRoute(r);
    });
    return () => {
      alive = false;
      offState();
      offHost();
      offNav();
    };
  }, [backend]);

  if (!state) {
    return (
      <div className="app app--loading" aria-busy="true">
        <TitleBar />
        <div className="center">
          <Spinner size={20} label="Loading" />
        </div>
      </div>
    );
  }

  const configured = state.connections.length > 0;
  const back = () => {
    const prev = history[history.length - 1];
    setHistory((h) => h.slice(0, -1));
    setRoute(prev ?? BACK[route] ?? 'welcome');
  };
  const showBack =
    route !== 'welcome' && (history.length > 0 || BACK[route] !== undefined) && route !== 'status';

  const tabs = configured ? (
    <nav aria-label="Sections" className="tabs">
      {(['servers', 'settings'] as const).map((t) => (
        <button
          key={t}
          type="button"
          className={route === t ? 'tabs__item is-current' : 'tabs__item'}
          aria-current={route === t ? 'page' : undefined}
          onClick={() => {
            setHistory([]);
            setRoute(t);
          }}
        >
          {t === 'servers' ? 'Servers' : 'Settings'}
        </button>
      ))}
    </nav>
  ) : null;

  return (
    <div className="app">
      <TitleBar onBack={showBack ? back : undefined} tabs={tabs} />
      <div className="scroll" key={route}>
        {route === 'welcome' && <Welcome state={state} go={go} />}
        {route === 'local' && <LocalSetup state={state} />}
        {route === 'remote' && <RemoteSetup state={state} onDone={() => setRoute('servers')} />}
        {route === 'guide' && <Guide state={state} go={go} />}
        {route === 'servers' && <Servers state={state} go={go} />}
        {route === 'settings' && <SettingsScreen state={state} />}
        {route === 'status' && <Status state={state} go={go} />}
      </div>
    </div>
  );
}
