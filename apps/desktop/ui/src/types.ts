/** Shapes returned by the Rust commands (`src-tauri/src/commands.rs`). */

export type ConnectionKind = 'local' | 'remote';

export interface ConnectionView {
  id: string;
  kind: ConnectionKind;
  name: string;
  origin: string | null;
  active: boolean;
}

export interface FailureInfo {
  title: string;
  message: string;
  code: string | null;
}

export interface HostStatus {
  state: 'idle' | 'starting' | 'running' | 'stopping' | 'stopped' | 'restarting' | 'crashed';
  port: number | null;
  origin: string | null;
  serverVersion: string | null;
  startedAt: number | null;
  sessionReady: boolean;
  attempt: number;
  restartInMs: number | null;
  failure: FailureInfo | null;
  /** The server's coarse activity while it runs (`activity` messages). */
  activity: 'idle' | 'syncing' | 'attention' | null;
}

export interface Settings {
  keepRunningInBackground: boolean;
  backgroundNoticeShown: boolean;
  demo: boolean;
}

export type LoginItem = 'enabled' | 'disabled' | 'requires_approval' | 'unavailable';

export interface SetupState {
  identity: {
    name: string;
    version: string;
    apiVersion: string;
    developmentBuild: boolean;
    locallySigned: boolean;
    repositoryUrl: string;
  };
  connections: ConnectionView[];
  active: string | null;
  host: HostStatus | null;
  settings: Settings;
  loginItem: LoginItem;
  dataDir: string;
  route: string | null;
  mainWindowOpen: boolean;
}

export interface ServerMeta {
  product: 'offtray';
  apiVersion: string;
  serverVersion: string;
  mode: 'desktop-host' | 'headless';
  setup: 'needs_owner' | 'ready';
  auth: { passkeys: boolean; enrollmentCode: boolean; recoveryCode: boolean };
}

export interface CheckResult {
  origin: string;
  suggestedName: string;
  meta: ServerMeta;
  secure: boolean;
}

/** Error from a command: a stable `kind` and a specific, display-ready message. */
export interface CmdError {
  kind: string;
  message: string;
}

export type HostAction = 'start' | 'stop' | 'restart';

export type Route = 'welcome' | 'local' | 'remote' | 'guide' | 'servers' | 'settings' | 'status';

export type DocsTopic = 'architecture' | 'server' | 'remote-access' | 'owner-setup' | 'desktop';
