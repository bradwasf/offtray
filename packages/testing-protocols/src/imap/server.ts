/**
 * Fake IMAP server for tests: a real TCP/TLS listener on 127.0.0.1 with an
 * ephemeral port, speaking enough IMAP for imapflow to work unmodified, plus a
 * control surface for fault injection and a command log for assertions.
 */
import net, { type Server, type Socket } from 'node:net';
import tls, { type SecureContext, type SecureVersion } from 'node:tls';
import { ImapSession, type FaultAction, type SessionHost } from './session';
import { FakeMailStore, type AddMessageOptions, type FakeMessage, type SpecialUse } from './store';

export type { FaultAction as ImapFaultAction } from './session';

export const DEFAULT_IMAP_CAPABILITIES: readonly string[] = [
  'IMAP4rev1',
  'LITERAL+',
  'SASL-IR',
  'AUTH=PLAIN',
  'ID',
  'NAMESPACE',
  'ENABLE',
  'UIDPLUS',
  'MOVE',
  'CONDSTORE',
  'IDLE',
  'SPECIAL-USE',
  'UNSELECT',
  'CHILDREN',
];

/** Server-side TLS constraints for negative and fallback tests. */
export interface FakeTlsConstraints {
  minVersion?: SecureVersion;
  maxVersion?: SecureVersion;
  /** OpenSSL group list the server accepts, e.g. `P-384`. */
  ecdhCurve?: string;
}

export type FakeTlsConfig =
  | ({ mode: 'implicit'; key: string; cert: string } & FakeTlsConstraints)
  | ({ mode: 'starttls'; key: string; cert: string } & FakeTlsConstraints)
  /** No TLS at all. Only for negative tests: a client must refuse to talk to it. */
  | { mode: 'plaintext' };

export interface FakeImapServerOptions {
  tls: FakeTlsConfig;
  users?: Array<{ username: string; password: string }>;
  /** Base capabilities; STARTTLS and LOGINDISABLED are added automatically. */
  capabilities?: readonly string[];
  /** Refuse LOGIN/AUTHENTICATE before STARTTLS (advertises LOGINDISABLED). Default true for `starttls`. */
  loginDisabledBeforeTls?: boolean;
  /** Hierarchy delimiter. Default `/`. */
  delimiter?: string;
  /** Default folders with SPECIAL-USE attributes. Default true. */
  defaultFolders?: boolean;
}

export interface ImapCommandLogEntry {
  session: number;
  tag: string;
  /** Upper-case command, `UID ` prefixed for UID commands, e.g. `UID FETCH`. */
  command: string;
  /** Arguments as received; LOGIN/AUTHENTICATE arguments are redacted, literals shown as `{size}`. */
  args: string;
  tls: boolean;
  selected: string | null;
}

export interface ImapFaultRule {
  /** Command to match, e.g. `UID FETCH`, `LOGIN`, `SELECT`. */
  command: string;
  /** Further narrows the match on the logged argument text. */
  match?: (args: string) => boolean;
  /** How many times the rule fires. Default 1. Use Infinity for always. */
  times?: number;
  action: FaultAction;
}

export const THROTTLE_LIMIT: FaultAction = {
  type: 'respond',
  status: 'NO',
  code: 'LIMIT',
  text: 'Too many requests',
};

/** The Microsoft 365 style throttling response imapflow recognises (ETHROTTLE). */
export function throttleBackoff(ms: number): FaultAction {
  return {
    type: 'respond',
    status: 'BAD',
    text: `Request is throttled. Suggested Backoff Time: ${ms} milliseconds`,
  };
}

export class FakeImapServer {
  readonly store: FakeMailStore;
  readonly commandLog: ImapCommandLogEntry[] = [];
  readonly authLog: Array<{ session: number; mechanism: string; tls: boolean; success: boolean }> =
    [];
  /** Every message whose \Seen flag was set by a FETCH (BODY[], RFC822, RFC822.TEXT). */
  readonly seenByFetch: Array<{ session: number; folder: string; uid: number }> = [];
  /** Delay applied before every command. */
  responseDelayMs = 0;

  private readonly options: FakeImapServerOptions;
  private readonly users: Map<string, string>;
  private capabilitySet: string[];
  private server: Server | null = null;
  private readonly sessions = new Set<ImapSession>();
  private readonly sockets = new Set<Socket>();
  private faults: Array<ImapFaultRule & { remaining: number }> = [];
  private sessionCounter = 0;
  private readonly host: SessionHost;
  private secureContext: SecureContext | null = null;
  private listenPort = 0;
  connectionCount = 0;

  constructor(options: FakeImapServerOptions) {
    this.options = options;
    this.users = new Map(
      (options.users ?? [{ username: 'user@example.test', password: 'app-password-1' }]).map(
        (u) => [u.username, u.password],
      ),
    );
    this.capabilitySet = [...(options.capabilities ?? DEFAULT_IMAP_CAPABILITIES)];
    this.store = new FakeMailStore({ delimiter: options.delimiter ?? '/' });
    this.host = this.createHost();
    if (options.defaultFolders !== false) {
      this.store.createFolder('Sent', { specialUse: '\\Sent' });
      this.store.createFolder('Drafts', { specialUse: '\\Drafts' });
      this.store.createFolder('Archive', { specialUse: '\\Archive' });
      this.store.createFolder('Trash', { specialUse: '\\Trash' });
      this.store.createFolder('Junk', { specialUse: '\\Junk' });
    }
  }

  /* --------------------------------------------------------------- lifecycle */

  async listen(): Promise<{ host: string; port: number }> {
    const tlsConfig = this.options.tls;
    const onSocket = (socket: Socket, secure: boolean): void => {
      this.connectionCount += 1;
      this.sessionCounter += 1;
      const session = new ImapSession(this.sessionCounter, socket, secure, this.host);
      this.sessions.add(session);
    };
    let server: Server;
    if (tlsConfig.mode === 'implicit') {
      server = tls.createServer(tlsServerOptions(tlsConfig), (socket) => onSocket(socket, true));
      server.on('tlsClientError', () => {
        // handshake failures are the client's business; nothing to report
      });
    } else {
      server = net.createServer((socket) => onSocket(socket, false));
    }
    server.on('connection', (socket: Socket) => {
      this.sockets.add(socket);
      socket.on('close', () => this.sockets.delete(socket));
      socket.on('error', () => undefined);
    });
    this.server = server;
    await new Promise<void>((resolve, reject) => {
      server.once('error', reject);
      server.listen(0, '127.0.0.1', () => {
        server.removeListener('error', reject);
        resolve();
      });
    });
    const address = server.address();
    if (!address || typeof address === 'string') {
      throw new Error('fake IMAP server: no address');
    }
    this.listenPort = address.port;
    return { host: '127.0.0.1', port: address.port };
  }

  get port(): number {
    return this.listenPort;
  }

  async close(): Promise<void> {
    this.dropConnections();
    const server = this.server;
    this.server = null;
    if (server) {
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  }

  /** Cuts every open connection abruptly. */
  dropConnections(): void {
    for (const session of [...this.sessions]) {
      session.destroy();
    }
    for (const socket of [...this.sockets]) {
      socket.destroy();
    }
  }

  get openSessions(): number {
    return this.sessions.size;
  }

  /* ------------------------------------------------------------ capabilities */

  get capabilities(): readonly string[] {
    return this.capabilitySet;
  }

  setCapabilities(capabilities: readonly string[]): void {
    this.capabilitySet = [...capabilities];
  }

  disableCapability(...names: string[]): void {
    const upper = names.map((n) => n.toUpperCase());
    this.capabilitySet = this.capabilitySet.filter((c) => !upper.includes(c.toUpperCase()));
  }

  enableCapability(...names: string[]): void {
    for (const name of names) {
      if (!this.capabilitySet.some((c) => c.toUpperCase() === name.toUpperCase())) {
        this.capabilitySet.push(name);
      }
    }
  }

  /* ------------------------------------------------------------------ users */

  setPassword(username: string, password: string): void {
    this.users.set(username, password);
  }

  /* ----------------------------------------------------------------- faults */

  /** Adds a fault rule; returns a function that removes it. */
  injectFault(rule: ImapFaultRule): () => void {
    const entry = { ...rule, remaining: rule.times ?? 1 };
    this.faults.push(entry);
    return () => {
      this.faults = this.faults.filter((f) => f !== entry);
    };
  }

  clearFaults(): void {
    this.faults = [];
  }

  /* ---------------------------------------------------------- mail control */

  /** Delivers a message as "another client" would (or the MTA). */
  addMessage(folder: string, raw: Buffer | string, options: AddMessageOptions = {}): FakeMessage {
    return this.store.addMessage(folder, raw, options);
  }

  removeMessage(folder: string, uid: number): void {
    this.store.expunge(folder, [uid]);
  }

  setFlags(folder: string, uid: number, flags: string[]): void {
    this.store.updateFlags(folder, uid, 'set', flags);
  }

  createFolder(
    path: string,
    options: { specialUse?: SpecialUse | null; selectable?: boolean } = {},
  ): void {
    this.store.createFolder(path, options);
  }

  renameFolder(from: string, to: string): void {
    this.store.renameFolder(from, to);
  }

  deleteFolder(path: string): void {
    this.store.deleteFolder(path);
  }

  bumpUidValidity(path: string): number {
    return this.store.bumpUidValidity(path);
  }

  messages(folder: string): FakeMessage[] {
    return [...this.store.requireFolder(folder).messages];
  }

  /* ------------------------------------------------------------- assertions */

  commands(name?: string): ImapCommandLogEntry[] {
    return name
      ? this.commandLog.filter((c) => c.command === name.toUpperCase())
      : [...this.commandLog];
  }

  /** FETCH commands that request a flag-setting body item (BODY[...], BINARY[...], RFC822, RFC822.TEXT). */
  flagSettingFetches(): ImapCommandLogEntry[] {
    return this.commandLog.filter(
      (c) =>
        (c.command === 'FETCH' || c.command === 'UID FETCH') &&
        (/\b(BODY|BINARY)\[/i.test(c.args) || /\bRFC822(?:\.TEXT)?(?![.\w])/i.test(c.args)),
    );
  }

  /** Plain EXPUNGE and CLOSE (which expunges implicitly). UID EXPUNGE is not included. */
  globalExpunges(): ImapCommandLogEntry[] {
    return this.commandLog.filter((c) => c.command === 'EXPUNGE' || c.command === 'CLOSE');
  }

  clearLogs(): void {
    this.commandLog.length = 0;
    this.authLog.length = 0;
    this.seenByFetch.length = 0;
  }

  /* ----------------------------------------------------- session host glue */

  private createHost(): SessionHost {
    // eslint-disable-next-line @typescript-eslint/no-this-alias -- getters below need the server instance
    const server = this;
    return {
      get store() {
        return server.store;
      },
      get tlsMode() {
        return server.options.tls.mode;
      },
      get loginDisabledBeforeTls() {
        return server.options.loginDisabledBeforeTls ?? server.options.tls.mode === 'starttls';
      },
      get responseDelayMs() {
        return server.responseDelayMs;
      },
      hasCapability: (name) =>
        this.capabilitySet.some((c) => c.toUpperCase() === name.toUpperCase()),
      baseCapabilities: () => [...this.capabilitySet],
      checkCredentials: (username, password) => {
        const expected = this.users.get(username);
        return expected !== undefined && expected === password;
      },
      createSecureContextForUpgrade: () => {
        if (!this.secureContext) {
          const cfg = this.options.tls;
          if (cfg.mode === 'plaintext') {
            throw new Error('no TLS configured');
          }
          this.secureContext = tls.createSecureContext(tlsServerOptions(cfg));
        }
        return this.secureContext;
      },
      recordCommand: (entry) => this.commandLog.push(entry),
      recordAuth: (entry) => this.authLog.push(entry),
      recordSeenByFetch: (entry) => this.seenByFetch.push(entry),
      takeFault: (command, args) => {
        const rule = this.faults.find(
          (f) =>
            f.remaining > 0 && f.command.toUpperCase() === command && (!f.match || f.match(args)),
        );
        if (!rule) {
          return null;
        }
        rule.remaining -= 1;
        if (rule.remaining <= 0) {
          this.faults = this.faults.filter((f) => f !== rule);
        }
        return rule.action;
      },
      sessionClosed: (session) => {
        this.sessions.delete(session);
      },
    };
  }
}

function tlsServerOptions(cfg: { key: string; cert: string } & FakeTlsConstraints): tls.TlsOptions {
  return {
    key: cfg.key,
    cert: cfg.cert,
    ...(cfg.minVersion ? { minVersion: cfg.minVersion } : {}),
    ...(cfg.maxVersion ? { maxVersion: cfg.maxVersion } : {}),
    ...(cfg.ecdhCurve ? { ecdhCurve: cfg.ecdhCurve } : {}),
  };
}

/** Creates and starts a fake IMAP server. */
export async function startFakeImapServer(options: FakeImapServerOptions): Promise<FakeImapServer> {
  const server = new FakeImapServer(options);
  await server.listen();
  return server;
}
