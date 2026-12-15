import { type Backend, CommandError } from './api';
import type {
  CheckResult,
  CmdError,
  ConnectionView,
  HostStatus,
  LoginItem,
  SetupState,
  Settings,
} from './types';

/** In-memory backend for `vite dev`, unit tests and screenshots. Synthetic
 * data only (reserved `example.com` / `*.test` names). */

export type Scenario = 'welcome' | 'starting' | 'running' | 'crashed' | 'servers' | 'remote-only';

const stopped: HostStatus = {
  state: 'stopped',
  port: null,
  origin: null,
  serverVersion: null,
  startedAt: null,
  sessionReady: false,
  attempt: 0,
  restartInMs: null,
  failure: null,
  activity: null,
};

const running = (now: number): HostStatus => ({
  state: 'running',
  port: 48123,
  origin: 'http://127.0.0.1:48123',
  serverVersion: '1.0.0',
  startedAt: now - 3 * 3600_000 - 12 * 60_000,
  sessionReady: true,
  attempt: 0,
  restartInMs: null,
  failure: null,
  activity: 'idle',
});

const local: ConnectionView = {
  id: 'local',
  kind: 'local',
  name: 'This Mac',
  origin: null,
  active: true,
};
const remote: ConnectionView = {
  id: 'home',
  kind: 'remote',
  name: 'Home server',
  origin: 'https://mail.example.com',
  active: false,
};

function initial(scenario: Scenario, now: number): SetupState {
  const base: SetupState = {
    identity: {
      name: 'Offtray',
      version: '1.0.0',
      apiVersion: 'v1',
      developmentBuild: true,
      locallySigned: true,
      repositoryUrl: 'https://github.com/example/offtray',
    },
    connections: [],
    active: null,
    host: null,
    settings: { keepRunningInBackground: true, backgroundNoticeShown: false, demo: false },
    loginItem: 'disabled',
    dataDir:
      '~/Library/Containers/app.offtray.Offtray/Data/Library/Application Support/app.offtray.Offtray',
    route: null,
    mainWindowOpen: false,
  };
  switch (scenario) {
    case 'welcome':
      return base;
    case 'starting':
      return {
        ...base,
        connections: [local],
        active: 'local',
        host: { ...stopped, state: 'starting' },
        route: 'status',
      };
    case 'running':
      return {
        ...base,
        connections: [local, remote],
        active: 'local',
        host: running(now),
        route: 'settings',
        mainWindowOpen: true,
      };
    case 'crashed':
      return {
        ...base,
        connections: [local],
        active: 'local',
        host: {
          ...stopped,
          state: 'crashed',
          failure: {
            title: 'The server keeps stopping',
            message:
              'It stopped 6 times in a few minutes (last: exit code 3). Offtray stopped retrying; see the log for details.',
            code: null,
          },
        },
        route: 'status',
      };
    case 'servers':
      return {
        ...base,
        connections: [
          local,
          remote,
          { ...remote, id: 'office', name: 'Office NAS', origin: 'https://nas.example.org:8443' },
        ],
        active: 'local',
        host: running(now),
        route: 'servers',
        mainWindowOpen: true,
      };
    case 'remote-only':
      return {
        ...base,
        connections: [{ ...remote, active: true }],
        active: 'home',
        route: 'servers',
        mainWindowOpen: true,
      };
  }
}

const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));

function fail(kind: string, message: string): CmdError {
  return { kind, message };
}

/** Simulated server checks keyed on the address, for designing every state. */
export function simulateCheck(address: string): CheckResult | CmdError {
  const a = address.trim().toLowerCase();
  if (!a) return fail('address', 'Enter the address of your server.');
  if (a.startsWith('http://') && !/^http:\/\/(localhost|127\.|\[::1\])/.test(a))
    return fail(
      'address',
      'This address uses plain http://, which is only allowed for this Mac (localhost). Use the server’s https:// address, for example from Tailscale Serve or your reverse proxy.',
    );
  if (a.includes('unreachable'))
    return fail(
      'unreachable',
      'Can’t reach the server. Check the address, and that this Mac is on the same private network (for example Tailscale is connected).',
    );
  if (a.includes('expired'))
    return fail(
      'certificate',
      'The server’s certificate has expired. Renew it on the server; Offtray never connects with an invalid certificate.',
    );
  if (a.includes('selfsigned'))
    return fail(
      'certificate',
      'The server’s certificate is not trusted by this Mac. Use a certificate from a trusted authority (Tailscale Serve provides one), or install your private CA in Keychain Access.',
    );
  if (a.includes('blog') || a.includes('notofftray'))
    return fail('not_offtray', 'That address answered, but it is not an Offtray server.');
  if (a.includes('old'))
    return fail(
      'incompatible_version',
      'This server speaks API v0; this app needs API v1. Update the app or the server so they match.',
    );
  const host = a.replace(/^https?:\/\//, '').replace(/\/.*$/, '');
  return {
    origin: `https://${host}`,
    suggestedName: host,
    secure: true,
    meta: {
      product: 'offtray',
      apiVersion: 'v1',
      serverVersion: '1.0.0',
      mode: 'headless',
      setup: a.includes('new') ? 'needs_owner' : 'ready',
      auth: {
        passkeys: !a.includes('new'),
        enrollmentCode: true,
        recoveryCode: !a.includes('new'),
      },
    },
  };
}

export function createMockBackend(
  scenario: Scenario = 'welcome',
  opts: { latency?: number } = {},
): Backend {
  const latency = opts.latency ?? 450;
  const now = Date.now();
  let state = initial(scenario, now);
  const stateListeners = new Set<(s: SetupState) => void>();
  const hostListeners = new Set<(s: HostStatus) => void>();
  const navListeners = new Set<(r: string) => void>();
  const publish = () => {
    for (const l of stateListeners) l({ ...state, route: null });
    if (state.host) for (const l of hostListeners) l(state.host);
  };
  const setHost = (h: HostStatus) => {
    state = { ...state, host: h };
    publish();
  };

  return {
    state() {
      return Promise.resolve(state);
    },
    async createLocal() {
      await delay(latency);
      if (!state.connections.some((c) => c.kind === 'local')) {
        state = {
          ...state,
          connections: [{ ...local }, ...state.connections.map((c) => ({ ...c, active: false }))],
          active: 'local',
        };
      }
      setHost({ ...stopped, state: 'starting' });
      setTimeout(() => setHost({ ...running(Date.now()), sessionReady: false }), latency * 2);
      setTimeout(() => setHost(running(Date.now())), latency * 3);
    },
    async checkServer(address) {
      await delay(latency);
      const r = simulateCheck(address);
      if ('kind' in r) throw new CommandError(r.kind, r.message);
      return r;
    },
    async addRemote(origin, name) {
      await delay(latency);
      const id = `r${state.connections.length}`;
      state = {
        ...state,
        connections: [
          ...state.connections.map((c) => ({ ...c, active: false })),
          { id, kind: 'remote', name, origin, active: true },
        ],
        active: id,
        mainWindowOpen: true,
      };
      publish();
    },
    async open(id) {
      await delay(latency / 2);
      state = {
        ...state,
        active: id,
        connections: state.connections.map((c) => ({ ...c, active: c.id === id })),
        mainWindowOpen: true,
      };
      publish();
    },
    rename(id, name) {
      state = {
        ...state,
        connections: state.connections.map((c) => (c.id === id ? { ...c, name } : c)),
      };
      publish();
      return Promise.resolve();
    },
    async remove(id) {
      await delay(latency);
      const removed = state.connections.find((c) => c.id === id);
      state = {
        ...state,
        connections: state.connections.filter((c) => c.id !== id),
        active: state.active === id ? null : state.active,
        host: removed?.kind === 'local' ? null : state.host,
      };
      publish();
    },
    async host(action) {
      await delay(latency / 2);
      if (action === 'stop') setHost({ ...stopped });
      else {
        setHost({ ...stopped, state: 'starting' });
        setTimeout(() => setHost(running(Date.now())), latency * 2);
      }
    },
    updateSettings(patch): Promise<Settings> {
      state = { ...state, settings: { ...state.settings, ...patch } };
      publish();
      return Promise.resolve(state.settings);
    },
    setLoginItem(enabled): Promise<LoginItem> {
      state = { ...state, loginItem: enabled ? 'enabled' : 'disabled' };
      publish();
      return Promise.resolve(state.loginItem);
    },
    async revealData() {},
    async showLogs() {},
    openDocs() {
      return Promise.resolve(true);
    },
    uninstallStop(): Promise<LoginItem> {
      setHost({ ...stopped });
      state = { ...state, loginItem: 'disabled' };
      publish();
      return Promise.resolve('disabled');
    },
    async deleteLocalData() {
      await delay(latency);
      state = {
        ...state,
        connections: state.connections.filter((c) => c.kind !== 'local'),
        host: null,
      };
      publish();
    },
    onState: (cb) => {
      stateListeners.add(cb);
      return () => stateListeners.delete(cb);
    },
    onHostStatus: (cb) => {
      hostListeners.add(cb);
      return () => hostListeners.delete(cb);
    },
    onNavigate: (cb) => {
      navListeners.add(cb);
      return () => navListeners.delete(cb);
    },
  };
}
