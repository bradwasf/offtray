import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type {
  CheckResult,
  CmdError,
  DocsTopic,
  HostAction,
  HostStatus,
  LoginItem,
  SetupState,
  Settings,
} from './types';

/** Everything the setup UI can ask of the app. One implementation talks to
 * Rust; the mock (dev, tests, screenshots) keeps state in memory. */
export interface Backend {
  state(): Promise<SetupState>;
  createLocal(): Promise<void>;
  checkServer(address: string): Promise<CheckResult>;
  addRemote(origin: string, name: string): Promise<void>;
  open(id: string): Promise<void>;
  rename(id: string, name: string): Promise<void>;
  remove(id: string, deleteLocalData: boolean): Promise<void>;
  host(action: HostAction): Promise<void>;
  updateSettings(
    patch: Partial<Pick<Settings, 'keepRunningInBackground' | 'demo'>>,
  ): Promise<Settings>;
  setLoginItem(enabled: boolean): Promise<LoginItem>;
  revealData(): Promise<void>;
  showLogs(): Promise<void>;
  openDocs(topic: DocsTopic): Promise<boolean>;
  uninstallStop(): Promise<LoginItem>;
  deleteLocalData(): Promise<void>;
  onState(cb: (s: SetupState) => void): () => void;
  onHostStatus(cb: (s: HostStatus) => void): () => void;
  onNavigate(cb: (route: string) => void): () => void;
}

/** A failed command, as an `Error` carrying the stable `kind`. */
export class CommandError extends Error implements CmdError {
  readonly kind: string;
  constructor(kind: string, message: string) {
    super(message);
    this.name = 'CommandError';
    this.kind = kind;
  }
}

export function toCmdError(e: unknown): CmdError {
  if (e && typeof e === 'object' && 'message' in e && typeof e.message === 'string') {
    const kind = 'kind' in e && typeof e.kind === 'string' ? e.kind : 'error';
    return { kind, message: e.message };
  }
  return { kind: 'error', message: typeof e === 'string' ? e : 'Something went wrong.' };
}

function subscribe<T>(event: string, cb: (payload: T) => void): () => void {
  let unlisten: (() => void) | null = null;
  let cancelled = false;
  void listen<T>(event, (e) => cb(e.payload)).then((fn) => {
    if (cancelled) fn();
    else unlisten = fn;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

const call = async <T>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    const err = toCmdError(e);
    throw new CommandError(err.kind, err.message);
  }
};

export const tauriBackend: Backend = {
  state: () => call('setup_state'),
  createLocal: () => call('setup_create_local'),
  checkServer: (address) => call('setup_check_server', { address }),
  addRemote: (origin, name) => call('setup_add_remote', { origin, name }),
  open: (id) => call('setup_open', { id }),
  rename: (id, name) => call('setup_rename', { id, name }),
  remove: (id, deleteLocalData) => call('setup_remove', { id, deleteLocalData }),
  host: (action) => call('host_control', { action }),
  updateSettings: (patch) => call('settings_update', { patch }),
  setLoginItem: (enabled) => call('login_item_set', { enabled }),
  revealData: () => call('reveal_data'),
  showLogs: () => call('show_logs'),
  openDocs: (topic) => call('open_docs', { topic }),
  uninstallStop: () => call('uninstall_stop'),
  deleteLocalData: () => call('delete_local_data', { confirm: 'delete' }),
  onState: (cb) => subscribe('app-state', cb),
  onHostStatus: (cb) => subscribe('host-status', cb),
  onNavigate: (cb) => subscribe('navigate', cb),
};
