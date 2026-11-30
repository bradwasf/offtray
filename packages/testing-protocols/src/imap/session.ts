/**
 * One client connection to the fake IMAP server: input framing (lines and
 * literals), command dispatch and the IMAP4rev1 subset described in the README.
 */
import type { Socket } from 'node:net';
import { TLSSocket, type SecureContext } from 'node:tls';
import { bodyStructureOf, envelopeOf, headerValue, resolvePart, type MimePart } from './mime';
import { decodeMailboxName, encodeMailboxName } from './mutf7';
import { FakeMailStore, type FakeFolder, type FakeMessage, type StoreEvent } from './store';
import {
  formatInternalDate,
  formatSequenceSet,
  ImapSyntaxError,
  isSequenceSet,
  parseDateTime,
  parseSearchDate,
  parseSequenceSet,
  Raw,
  serialize,
  tokenBytes,
  tokenize,
  tokenText,
  utcDay,
  type CommandPart,
  type ResponseValue,
  type Token,
} from './wire';

/** What the session needs from the server that owns it. */
export interface SessionHost {
  readonly store: FakeMailStore;
  readonly tlsMode: 'implicit' | 'starttls' | 'plaintext';
  readonly loginDisabledBeforeTls: boolean;
  readonly responseDelayMs: number;
  hasCapability(name: string): boolean;
  baseCapabilities(): string[];
  checkCredentials(username: string, password: string): boolean;
  createSecureContextForUpgrade(): SecureContext;
  recordCommand(entry: {
    session: number;
    tag: string;
    command: string;
    args: string;
    tls: boolean;
    selected: string | null;
  }): void;
  recordAuth(entry: { session: number; mechanism: string; tls: boolean; success: boolean }): void;
  recordSeenByFetch(entry: { session: number; folder: string; uid: number }): void;
  takeFault(command: string, args: string): FaultAction | null;
  sessionClosed(session: ImapSession): void;
}

export type FaultAction =
  | { type: 'respond'; status: 'NO' | 'BAD'; code?: string; text?: string }
  | { type: 'bye'; text?: string }
  | { type: 'drop'; afterUntagged?: number }
  | { type: 'delay'; ms: number };

/** Thrown by handlers that already wrote their tagged response. */
class AlreadyResponded extends Error {}

class CommandError extends Error {
  constructor(
    readonly status: 'NO' | 'BAD',
    message: string,
    readonly code?: string,
  ) {
    super(message);
  }
}

interface Selection {
  folder: FakeFolder;
  readOnly: boolean;
  /** UIDs in sequence-number order as this client knows them. */
  view: number[];
  /** UIDs that exist but have not been announced with EXISTS yet. */
  pendingNew: number[];
}

const MAX_LINE = 1024 * 1024;
const SYSTEM_FLAGS = ['\\Answered', '\\Flagged', '\\Deleted', '\\Seen', '\\Draft'];

export class ImapSession {
  private socket: Socket;
  private tls: boolean;
  private state: 'not-auth' | 'auth' | 'logout' = 'not-auth';
  private selected: Selection | null = null;
  private pending: StoreEvent[] = [];
  private condstore = false;
  private idling = false;
  private closed = false;
  /** Set once an injected drop is pending: nothing more is written. */
  private muted = false;

  private buffer: Buffer = Buffer.alloc(0);
  private parts: CommandPart[] = [];
  private literalRemaining: number | null = null;
  private lineWaiter: ((line: string) => void) | null = null;
  private queue: CommandPart[][] = [];
  private running = false;

  private untaggedBudget: number | null = null;
  private readonly unsubscribe: () => void;
  private readonly onDataBound = (chunk: Buffer): void => this.onData(chunk);

  constructor(
    readonly id: number,
    socket: Socket,
    secure: boolean,
    private readonly host: SessionHost,
  ) {
    this.socket = socket;
    this.tls = secure;
    this.attach(socket);
    this.unsubscribe = host.store.onEvent((event) => this.onStoreEvent(event));
    this.write(`* OK [CAPABILITY ${this.capabilities().join(' ')}] Fake IMAP server ready\r\n`);
  }

  get isSecure(): boolean {
    return this.tls;
  }

  get selectedPath(): string | null {
    return this.selected?.folder.path ?? null;
  }

  private attach(socket: Socket): void {
    socket.on('data', this.onDataBound);
    socket.on('error', () => this.close());
    socket.on('close', () => this.close());
  }

  /** Ends the connection abruptly (fault injection / control API). */
  destroy(): void {
    this.socket.destroy();
    this.close();
  }

  /** Sends BYE and closes (server shutdown, mailbox reset). */
  bye(text: string): void {
    if (this.closed) {
      return;
    }
    this.write(`* BYE ${text}\r\n`);
    this.socket.end();
    this.close();
  }

  private close(): void {
    if (this.closed) {
      return;
    }
    this.closed = true;
    this.unsubscribe();
    this.host.sessionClosed(this);
  }

  /* --------------------------------------------------------------- output */

  private write(data: string | Buffer): void {
    if (this.closed || this.muted || this.socket.destroyed) {
      return;
    }
    const buf = typeof data === 'string' ? Buffer.from(data, 'utf8') : data;
    this.socket.write(buf);
    if (this.untaggedBudget !== null && buf[0] === 0x2a /* '*' */) {
      this.untaggedBudget -= 1;
      if (this.untaggedBudget <= 0) {
        this.untaggedBudget = null;
        // Let the partial response reach the client, then cut the connection.
        this.muted = true;
        setImmediate(() => this.destroy());
      }
    }
  }

  private untagged(...pieces: Array<string | Buffer>): void {
    this.write(
      Buffer.concat([
        Buffer.from('* '),
        ...pieces.map((p) => (typeof p === 'string' ? Buffer.from(p, 'utf8') : p)),
        Buffer.from('\r\n'),
      ]),
    );
  }

  private capabilities(): string[] {
    const caps = this.host
      .baseCapabilities()
      .filter((c) => c !== 'STARTTLS' && c !== 'LOGINDISABLED');
    const out: string[] = [];
    const loginDisabled = !this.tls && this.host.loginDisabledBeforeTls;
    for (const cap of caps) {
      if (loginDisabled && cap.startsWith('AUTH=')) {
        continue;
      }
      out.push(cap);
    }
    if (!this.tls && this.host.tlsMode === 'starttls') {
      out.push('STARTTLS');
    }
    if (loginDisabled) {
      out.push('LOGINDISABLED');
    }
    return out;
  }

  /* ---------------------------------------------------------------- input */

  private onData(chunk: Buffer): void {
    this.buffer = this.buffer.length ? Buffer.concat([this.buffer, chunk]) : chunk;
    this.pump();
  }

  private pump(): void {
    while (!this.closed) {
      if (this.literalRemaining !== null) {
        if (this.buffer.length < this.literalRemaining) {
          return;
        }
        this.parts.push({
          kind: 'literal',
          value: Buffer.from(this.buffer.subarray(0, this.literalRemaining)),
        });
        this.buffer = this.buffer.subarray(this.literalRemaining);
        this.literalRemaining = null;
        continue;
      }
      const nl = this.buffer.indexOf('\r\n');
      if (nl < 0) {
        if (this.buffer.length > MAX_LINE) {
          this.bye('Line too long');
        }
        return;
      }
      const line = this.buffer.subarray(0, nl).toString('utf8');
      this.buffer = this.buffer.subarray(nl + 2);
      if (this.lineWaiter && this.parts.length === 0) {
        const waiter = this.lineWaiter;
        this.lineWaiter = null;
        waiter(line);
        continue;
      }
      const literal = /~?\{(\d+)(\+?)\}$/.exec(line);
      this.parts.push({ kind: 'text', value: line });
      if (literal) {
        this.literalRemaining = Number(literal[1]);
        if (literal[2] !== '+') {
          this.write('+ Ready for literal data\r\n');
        }
        continue;
      }
      this.queue.push(this.parts);
      this.parts = [];
      void this.runQueue();
    }
  }

  private waitForLine(): Promise<string> {
    return new Promise((resolve) => {
      this.lineWaiter = resolve;
      this.pump();
    });
  }

  private async runQueue(): Promise<void> {
    if (this.running) {
      return;
    }
    this.running = true;
    try {
      while (!this.closed) {
        const next = this.queue.shift();
        if (!next) {
          break;
        }
        await this.execute(next);
      }
    } finally {
      this.running = false;
    }
  }

  /* ------------------------------------------------------------- dispatch */

  private async execute(parts: CommandPart[]): Promise<void> {
    let tokens: Token[];
    try {
      tokens = tokenize(parts);
    } catch {
      const tag = /^(\S+)/.exec(parts[0]?.kind === 'text' ? parts[0].value : '')?.[1] ?? '*';
      this.write(`${tag} BAD Syntax error\r\n`);
      return;
    }
    const tagToken = tokens[0];
    const nameToken = tokens[1];
    if (tagToken?.type !== 'atom' || nameToken?.type !== 'atom') {
      this.write('* BAD Missing tag or command\r\n');
      return;
    }
    const tag = tagToken.value;
    let command = nameToken.value.toUpperCase();
    let args = tokens.slice(2);
    if (command === 'UID') {
      const sub = args[0];
      if (sub?.type !== 'atom') {
        this.write(`${tag} BAD UID needs a command\r\n`);
        return;
      }
      command = `UID ${sub.value.toUpperCase()}`;
      args = args.slice(1);
    }
    const argText =
      command === 'LOGIN' || command === 'AUTHENTICATE' ? '[redacted]' : renderArgs(args);
    this.host.recordCommand({
      session: this.id,
      tag,
      command,
      args: argText,
      tls: this.tls,
      selected: this.selectedPath,
    });

    if (this.host.responseDelayMs > 0) {
      await delay(this.host.responseDelayMs);
    }
    const fault = this.host.takeFault(command, argText);
    if (fault) {
      if (fault.type === 'delay') {
        await delay(fault.ms);
      } else if (fault.type === 'respond') {
        const code = fault.code ? `[${fault.code}] ` : '';
        this.write(`${tag} ${fault.status} ${code}${fault.text ?? 'Injected failure'}\r\n`);
        return;
      } else if (fault.type === 'bye') {
        this.bye(fault.text ?? 'Injected disconnect');
        return;
      } else if (fault.afterUntagged === undefined) {
        this.destroy();
        return;
      } else {
        this.untaggedBudget = fault.afterUntagged;
      }
    }
    if (this.closed) {
      return;
    }

    // EXPUNGE must not be sent during FETCH/STORE/SEARCH (RFC 3501 7.4.1); UID variants
    // may get EXISTS/EXPUNGE first. Flag updates are deferred out of these commands so a
    // client sees them on its next NOOP/IDLE rather than mixed into its own results.
    const sequenceSensitive = command === 'FETCH' || command === 'STORE' || command === 'SEARCH';
    const uidData = command === 'UID FETCH' || command === 'UID STORE' || command === 'UID SEARCH';
    try {
      if (uidData) {
        this.flush(false);
      } else if (!sequenceSensitive && command !== 'IDLE') {
        this.flush();
      }
      const text = await this.handle(tag, command, args);
      if (this.closed || this.muted) {
        return;
      }
      if (!sequenceSensitive && !uidData) {
        this.flush();
      }
      this.write(`${tag} OK ${text ?? `${command} completed`}\r\n`);
    } catch (err) {
      if (this.closed || this.muted || err instanceof AlreadyResponded) {
        return;
      }
      if (err instanceof CommandError) {
        const code = err.code ? `[${err.code}] ` : '';
        this.write(`${tag} ${err.status} ${code}${err.message}\r\n`);
      } else if (err instanceof ImapSyntaxError) {
        this.write(`${tag} BAD ${err.message}\r\n`);
      } else {
        this.write(`${tag} NO [SERVERBUG] Internal error\r\n`);
      }
    }
  }

  private requireAuth(): void {
    if (this.state !== 'auth') {
      throw new CommandError('BAD', 'Not authenticated');
    }
  }

  private requireSelected(): Selection {
    this.requireAuth();
    if (!this.selected) {
      throw new CommandError('BAD', 'No mailbox selected');
    }
    return this.selected;
  }

  private requireCapability(name: string): void {
    if (!this.host.hasCapability(name)) {
      throw new CommandError('BAD', `Unknown command (${name} not supported)`);
    }
  }

  /** Returns the text of the tagged OK, or undefined for the default. */
  private async handle(tag: string, command: string, args: Token[]): Promise<string | undefined> {
    switch (command) {
      case 'CAPABILITY':
        this.untagged(`CAPABILITY ${this.capabilities().join(' ')}`);
        return undefined;
      case 'NOOP':
      case 'CHECK':
        return undefined;
      case 'LOGOUT':
        this.untagged('BYE Logging out');
        this.write(`${tag} OK LOGOUT completed\r\n`);
        this.state = 'logout';
        this.socket.end();
        this.close();
        return undefined;
      case 'STARTTLS':
        return this.startTls(tag);
      case 'LOGIN':
        return this.login(tokenText(args[0]), tokenText(args[1]), 'LOGIN');
      case 'AUTHENTICATE':
        return this.authenticate(args);
      case 'ID':
        this.untagged('ID ("name" "offtray-fake-imap" "version" "1")');
        return undefined;
      case 'ENABLE':
        return this.enable(args);
      case 'NAMESPACE':
        this.requireAuth();
        this.requireCapability('NAMESPACE');
        this.untagged(
          Buffer.concat([
            Buffer.from('NAMESPACE (("" '),
            serialize(this.host.store.delimiter),
            Buffer.from(')) NIL NIL'),
          ]),
        );
        return undefined;
      case 'LIST':
      case 'LSUB':
        return this.list(command, args);
      case 'STATUS':
        return this.status(args);
      case 'SELECT':
      case 'EXAMINE':
        return this.select(command, args);
      case 'CREATE':
        return this.create(args);
      case 'DELETE':
        return this.deleteMailbox(args);
      case 'RENAME':
        return this.rename(args);
      case 'SUBSCRIBE':
      case 'UNSUBSCRIBE':
        this.requireAuth();
        this.folderOrFail(tokenText(args[0])).subscribed = command === 'SUBSCRIBE';
        return undefined;
      case 'FETCH':
      case 'UID FETCH':
        return this.fetch(args, command === 'UID FETCH');
      case 'SEARCH':
      case 'UID SEARCH':
        return this.search(args, command === 'UID SEARCH');
      case 'STORE':
      case 'UID STORE':
        return this.storeFlags(args, command === 'UID STORE');
      case 'COPY':
      case 'UID COPY':
        return this.copyOrMove(args, command === 'UID COPY', false);
      case 'MOVE':
      case 'UID MOVE':
        this.requireCapability('MOVE');
        return this.copyOrMove(args, command === 'UID MOVE', true);
      case 'APPEND':
        return this.append(args);
      case 'EXPUNGE':
        return this.expunge(null);
      case 'UID EXPUNGE':
        this.requireCapability('UIDPLUS');
        return this.expunge(tokenText(args[0]));
      case 'CLOSE':
        return this.closeMailbox(true);
      case 'UNSELECT':
        this.requireCapability('UNSELECT');
        return this.closeMailbox(false);
      case 'IDLE':
        return this.idle();
      default:
        throw new CommandError('BAD', 'Unknown command');
    }
  }

  /* ------------------------------------------------------ connection state */

  private startTls(tag: string): string | undefined {
    if (this.host.tlsMode !== 'starttls' || this.tls) {
      throw new CommandError('BAD', 'STARTTLS not available');
    }
    if (this.state !== 'not-auth') {
      throw new CommandError('BAD', 'Already authenticated');
    }
    this.write(`${tag} OK Begin TLS negotiation now\r\n`);
    const raw = this.socket;
    raw.removeListener('data', this.onDataBound);
    // Anything the client sent after STARTTLS and before the handshake is discarded.
    this.buffer = Buffer.alloc(0);
    this.parts = [];
    const secure = new TLSSocket(raw, {
      isServer: true,
      secureContext: this.host.createSecureContextForUpgrade(),
    });
    secure.on('secure', () => {
      this.tls = true;
    });
    this.socket = secure;
    this.attach(secure);
    // The tagged OK was already written.
    throw new AlreadyResponded();
  }

  private login(username: string, password: string, mechanism: string): string {
    if (this.state !== 'not-auth') {
      throw new CommandError('BAD', 'Already authenticated');
    }
    if (!this.tls && this.host.loginDisabledBeforeTls) {
      throw new CommandError('NO', 'Login is disabled before STARTTLS', 'PRIVACYREQUIRED');
    }
    const success = this.host.checkCredentials(username, password);
    this.host.recordAuth({ session: this.id, mechanism, tls: this.tls, success });
    if (!success) {
      throw new CommandError('NO', 'Authentication failed', 'AUTHENTICATIONFAILED');
    }
    this.state = 'auth';
    return `[CAPABILITY ${this.capabilities().join(' ')}] Logged in`;
  }

  private async authenticate(args: Token[]): Promise<string> {
    const mechanism = tokenText(args[0]).toUpperCase();
    if (mechanism !== 'PLAIN' || !this.host.hasCapability('AUTH=PLAIN')) {
      throw new CommandError('NO', 'Unsupported mechanism', 'CANNOT');
    }
    if (this.state !== 'not-auth') {
      throw new CommandError('BAD', 'Already authenticated');
    }
    if (!this.tls && this.host.loginDisabledBeforeTls) {
      throw new CommandError('NO', 'Authentication is disabled before STARTTLS', 'PRIVACYREQUIRED');
    }
    let response: string;
    if (args[1]) {
      response = tokenText(args[1]);
    } else {
      this.write('+ \r\n');
      response = (await this.waitForLine()).trim();
    }
    if (response === '*') {
      throw new CommandError('BAD', 'Authentication canceled');
    }
    const decoded = Buffer.from(response === '=' ? '' : response, 'base64')
      .toString('utf8')
      .split('\u0000');
    const username = decoded[1] ?? '';
    const password = decoded[2] ?? '';
    return this.login(username, password, 'AUTHENTICATE PLAIN');
  }

  private enable(args: Token[]): string | undefined {
    this.requireAuth();
    this.requireCapability('ENABLE');
    const enabled: string[] = [];
    for (const arg of args) {
      const name = tokenText(arg).toUpperCase();
      if (name === 'CONDSTORE' && this.host.hasCapability('CONDSTORE')) {
        this.condstore = true;
        enabled.push(name);
      }
    }
    this.untagged(`ENABLED${enabled.length ? ' ' + enabled.join(' ') : ''}`);
    return undefined;
  }

  /* ------------------------------------------------------------ mailboxes */

  private folderName(token: Token | undefined): string {
    return FakeMailStore.normalize(decodeMailboxName(tokenText(token)));
  }

  private folderOrFail(encoded: string): FakeFolder {
    const folder = this.host.store.getFolder(decodeMailboxName(encoded));
    if (!folder) {
      throw new CommandError('NO', 'Mailbox does not exist', 'NONEXISTENT');
    }
    return folder;
  }

  private list(command: 'LIST' | 'LSUB', rawArgs: Token[]): string | undefined {
    this.requireAuth();
    let args = rawArgs;
    if (args[0]?.type === 'list') {
      // LIST-EXTENDED selection options are not supported; ignore them.
      args = args.slice(1);
    }
    const reference = decodeMailboxName(tokenText(args[0]));
    const pattern = decodeMailboxName(tokenText(args[1]));
    const delimiter = this.host.store.delimiter;
    if (pattern === '' && command === 'LIST') {
      this.untagged(
        Buffer.concat([
          Buffer.from('LIST (\\Noselect) '),
          serialize(delimiter),
          Buffer.from(' ""'),
        ]),
      );
      return undefined;
    }
    const full = reference + pattern;
    const regex = new RegExp(
      '^' +
        full
          .split('')
          .map((ch) => {
            if (ch === '*') {
              return '.*';
            }
            if (ch === '%') {
              return `[^${escapeRegex(delimiter)}]*`;
            }
            return escapeRegex(ch);
          })
          .join('') +
        '$',
    );
    const inboxRegex = new RegExp(regex.source, 'i');
    const folders = this.host.store
      .listFolders()
      .sort((a, b) =>
        a.path === 'INBOX' ? -1 : b.path === 'INBOX' ? 1 : a.path.localeCompare(b.path),
      );
    for (const folder of folders) {
      const matches =
        folder.path === 'INBOX' ? inboxRegex.test(folder.path) : regex.test(folder.path);
      if (!matches) {
        continue;
      }
      if (command === 'LSUB' && !folder.subscribed) {
        continue;
      }
      const flags: string[] = [];
      const hasChildren = folders.some((f) => f.path.startsWith(folder.path + delimiter));
      if (this.host.hasCapability('CHILDREN')) {
        flags.push(hasChildren ? '\\HasChildren' : '\\HasNoChildren');
      }
      if (!folder.selectable) {
        flags.push('\\Noselect');
      }
      if (folder.specialUse && this.host.hasCapability('SPECIAL-USE') && command === 'LIST') {
        flags.push(folder.specialUse);
      }
      this.untagged(
        Buffer.concat([
          Buffer.from(`${command} (${flags.join(' ')}) `),
          serialize(delimiter),
          Buffer.from(' '),
          serialize(encodeMailboxName(folder.path)),
        ]),
      );
    }
    return undefined;
  }

  private status(args: Token[]): string | undefined {
    this.requireAuth();
    const folder = this.folderOrFail(tokenText(args[0]));
    const items = args[1];
    if (items?.type !== 'list') {
      throw new CommandError('BAD', 'STATUS needs a list of items');
    }
    const values: ResponseValue[] = [];
    for (const item of items.items) {
      const name = tokenText(item).toUpperCase();
      switch (name) {
        case 'MESSAGES':
          values.push(new Raw(name), folder.messages.length);
          break;
        case 'RECENT':
          values.push(new Raw(name), 0);
          break;
        case 'UIDNEXT':
          values.push(new Raw(name), folder.uidNext);
          break;
        case 'UIDVALIDITY':
          values.push(new Raw(name), folder.uidValidity);
          break;
        case 'UNSEEN':
          values.push(new Raw(name), folder.messages.filter((m) => !m.flags.has('\\Seen')).length);
          break;
        case 'HIGHESTMODSEQ':
          this.requireCapability('CONDSTORE');
          values.push(new Raw(name), folder.highestModseq);
          break;
        default:
          throw new CommandError('BAD', 'Unsupported STATUS item');
      }
    }
    this.untagged(
      Buffer.concat([
        Buffer.from('STATUS '),
        serialize(encodeMailboxName(folder.path)),
        Buffer.from(' '),
        serialize(values),
      ]),
    );
    return undefined;
  }

  private select(command: 'SELECT' | 'EXAMINE', args: Token[]): string {
    this.requireAuth();
    this.selected = null;
    this.pending = [];
    const folder = this.folderOrFail(tokenText(args[0]));
    if (!folder.selectable) {
      throw new CommandError('NO', 'Mailbox is not selectable', 'CANNOT');
    }
    const params = args[1];
    if (params?.type === 'list') {
      for (const p of params.items) {
        const name = tokenText(p).toUpperCase();
        if (name === 'CONDSTORE') {
          this.requireCapability('CONDSTORE');
          this.condstore = true;
        } else {
          throw new CommandError('BAD', 'Unsupported SELECT parameter');
        }
      }
    }
    const readOnly = command === 'EXAMINE';
    this.selected = { folder, readOnly, view: folder.messages.map((m) => m.uid), pendingNew: [] };
    this.untagged(`FLAGS (${SYSTEM_FLAGS.join(' ')})`);
    this.untagged(
      `OK [PERMANENTFLAGS (${readOnly ? '' : SYSTEM_FLAGS.join(' ') + ' \\*'})] Flags permitted`,
    );
    this.untagged(`${folder.messages.length} EXISTS`);
    this.untagged('0 RECENT');
    this.untagged(`OK [UIDVALIDITY ${folder.uidValidity}] UIDs valid`);
    this.untagged(`OK [UIDNEXT ${folder.uidNext}] Predicted next UID`);
    if (this.host.hasCapability('CONDSTORE')) {
      this.untagged(`OK [HIGHESTMODSEQ ${folder.highestModseq}] Highest`);
    }
    return `[${readOnly ? 'READ-ONLY' : 'READ-WRITE'}] ${command} completed`;
  }

  private create(args: Token[]): string | undefined {
    this.requireAuth();
    const name = this.folderName(args[0]).replace(
      new RegExp(escapeRegex(this.host.store.delimiter) + '$'),
      '',
    );
    if (this.host.store.getFolder(name)) {
      throw new CommandError('NO', 'Mailbox already exists', 'ALREADYEXISTS');
    }
    this.host.store.createFolder(name);
    return undefined;
  }

  private deleteMailbox(args: Token[]): string | undefined {
    this.requireAuth();
    const folder = this.folderOrFail(tokenText(args[0]));
    if (folder.path === 'INBOX') {
      throw new CommandError('NO', 'Cannot delete INBOX');
    }
    this.host.store.deleteFolder(folder.path, this.id);
    return undefined;
  }

  private rename(args: Token[]): string | undefined {
    this.requireAuth();
    const folder = this.folderOrFail(tokenText(args[0]));
    const target = this.folderName(args[1]);
    if (folder.path === 'INBOX') {
      throw new CommandError('NO', 'Renaming INBOX is not supported by the fake server', 'CANNOT');
    }
    if (this.host.store.getFolder(target)) {
      throw new CommandError('NO', 'Target exists', 'ALREADYEXISTS');
    }
    this.host.store.renameFolder(folder.path, target, this.id);
    return undefined;
  }

  /* ---------------------------------------------------------- selection */

  private onStoreEvent(event: StoreEvent): void {
    const sel = this.selected;
    if (!sel || event.folder !== sel.folder) {
      return;
    }
    if (event.type === 'reset') {
      if (event.origin === this.id) {
        this.selected = null;
        this.pending = [];
      } else {
        this.bye('Mailbox identity changed');
      }
      return;
    }
    if (event.type === 'flags' && event.origin === this.id) {
      return;
    }
    this.pending.push(event);
    if (this.idling) {
      this.flush();
    }
  }

  /** Reports queued changes to the selected mailbox. */
  private flush(includeFlags = true): void {
    const sel = this.selected;
    if (!sel) {
      this.pending = [];
      return;
    }
    const events = includeFlags ? this.pending : this.pending.filter((e) => e.type !== 'flags');
    this.pending = includeFlags ? [] : this.pending.filter((e) => e.type === 'flags');
    for (const event of events) {
      if (event.type === 'exists') {
        if (!sel.view.includes(event.uid) && !sel.pendingNew.includes(event.uid)) {
          sel.pendingNew.push(event.uid);
        }
      } else if (event.type === 'expunge') {
        const pendingIndex = sel.pendingNew.indexOf(event.uid);
        if (pendingIndex >= 0) {
          sel.pendingNew.splice(pendingIndex, 1);
          continue;
        }
        const index = sel.view.indexOf(event.uid);
        if (index >= 0) {
          this.untagged(`${index + 1} EXPUNGE`);
          sel.view.splice(index, 1);
        }
      } else if (event.type === 'flags') {
        const index = sel.view.indexOf(event.uid);
        const message = sel.folder.messages.find((m) => m.uid === event.uid);
        if (index >= 0 && message) {
          this.untagged(
            `${index + 1} FETCH (UID ${message.uid} ${this.flagsItem(message)}${this.modseqItem(message)})`,
          );
        }
      }
    }
    if (sel.pendingNew.length > 0) {
      sel.view.push(...sel.pendingNew.sort((a, b) => a - b));
      sel.pendingNew = [];
      this.untagged(`${sel.view.length} EXISTS`);
    }
  }

  private flagsItem(message: FakeMessage): string {
    return `FLAGS (${[...message.flags].join(' ')})`;
  }

  private modseqItem(message: FakeMessage): string {
    return this.condstore ? ` MODSEQ (${message.modseq})` : '';
  }

  /** Messages addressed by a sequence or UID set, in mailbox order, with their sequence numbers. */
  private resolveSet(
    sel: Selection,
    set: string,
    uidMode: boolean,
  ): Array<{ message: FakeMessage; seq: number }> {
    const out: Array<{ message: FakeMessage; seq: number }> = [];
    if (uidMode) {
      const max = sel.view.length ? Math.max(...sel.view) : 0;
      if (max === 0) {
        parseSequenceSet(set, 0);
        return out;
      }
      const contains = parseSequenceSet(set, max);
      sel.view.forEach((uid, index) => {
        const message = sel.folder.messages.find((m) => m.uid === uid);
        if (message && contains(uid)) {
          out.push({ message, seq: index + 1 });
        }
      });
      return out;
    }
    const contains = parseSequenceSet(set, sel.view.length);
    sel.view.forEach((uid, index) => {
      const message = sel.folder.messages.find((m) => m.uid === uid);
      if (message && contains(index + 1)) {
        out.push({ message, seq: index + 1 });
      }
    });
    return out;
  }

  /* ---------------------------------------------------------------- FETCH */

  private fetch(args: Token[], uidMode: boolean): string | undefined {
    const sel = this.requireSelected();
    const set = tokenText(args[0]);
    const itemsToken = args[1];
    if (!itemsToken) {
      throw new CommandError('BAD', 'Missing FETCH items');
    }
    let items: string[] =
      itemsToken.type === 'list'
        ? itemsToken.items.map((t) => tokenText(t))
        : [tokenText(itemsToken)];
    items = items.flatMap((item) => {
      switch (item.toUpperCase()) {
        case 'ALL':
          return ['FLAGS', 'INTERNALDATE', 'RFC822.SIZE', 'ENVELOPE'];
        case 'FAST':
          return ['FLAGS', 'INTERNALDATE', 'RFC822.SIZE'];
        case 'FULL':
          return ['FLAGS', 'INTERNALDATE', 'RFC822.SIZE', 'ENVELOPE', 'BODY'];
        default:
          return [item];
      }
    });
    let changedSince: number | null = null;
    const modifiers = args[2];
    if (modifiers?.type === 'list') {
      for (let i = 0; i < modifiers.items.length; i++) {
        const name = tokenText(modifiers.items[i]).toUpperCase();
        if (name === 'CHANGEDSINCE') {
          this.requireCapability('CONDSTORE');
          changedSince = Number(tokenText(modifiers.items[i + 1]));
          i++;
        } else {
          throw new CommandError('BAD', `Unsupported FETCH modifier ${name}`);
        }
      }
    }
    if (changedSince !== null || items.some((i) => i.toUpperCase() === 'MODSEQ')) {
      this.requireCapability('CONDSTORE');
      this.condstore = true;
    }
    if (uidMode && !items.some((i) => i.toUpperCase() === 'UID')) {
      items.unshift('UID');
    }
    for (const { message, seq } of this.resolveSet(sel, set, uidMode)) {
      if (changedSince !== null && message.modseq <= changedSince) {
        continue;
      }
      const pieces: Buffer[] = [];
      let flagsReported = false;
      let markSeen = false;
      for (const item of items) {
        const upper = item.toUpperCase();
        if (upper === 'UID') {
          pieces.push(Buffer.from(`UID ${message.uid}`));
        } else if (upper === 'FLAGS') {
          flagsReported = true;
          pieces.push(Buffer.from(this.flagsItem(message)));
        } else if (upper === 'INTERNALDATE') {
          pieces.push(Buffer.from(`INTERNALDATE "${formatInternalDate(message.internalDate)}"`));
        } else if (upper === 'RFC822.SIZE') {
          pieces.push(Buffer.from(`RFC822.SIZE ${message.raw.length}`));
        } else if (upper === 'ENVELOPE') {
          pieces.push(
            Buffer.concat([
              Buffer.from('ENVELOPE '),
              serialize(envelopeOf(this.host.store.parsed(message))),
            ]),
          );
        } else if (upper === 'BODYSTRUCTURE' || upper === 'BODY') {
          pieces.push(
            Buffer.concat([
              Buffer.from(`${upper} `),
              serialize(
                bodyStructureOf(this.host.store.parsed(message), upper === 'BODYSTRUCTURE'),
              ),
            ]),
          );
        } else if (upper === 'MODSEQ') {
          // added below for every response when CONDSTORE is active
        } else if (upper === 'RFC822' || upper === 'RFC822.TEXT' || upper === 'RFC822.HEADER') {
          const part = this.host.store.parsed(message);
          const content =
            upper === 'RFC822' ? message.raw : upper === 'RFC822.TEXT' ? part.body : part.header;
          if (upper !== 'RFC822.HEADER') {
            markSeen = true;
          }
          pieces.push(Buffer.concat([Buffer.from(`${upper} `), serialize(content)]));
        } else {
          const section =
            /^(BODY|BODY\.PEEK|BINARY|BINARY\.PEEK)\[(.*)\](?:<(\d+)(?:\.(\d+))?>)?$/i.exec(item);
          if (!section) {
            throw new CommandError('BAD', 'Unsupported FETCH item');
          }
          const kind = (section[1] ?? '').toUpperCase();
          if (kind.startsWith('BINARY')) {
            this.requireCapability('BINARY');
          }
          const spec = section[2] ?? '';
          let content = this.sectionContent(this.host.store.parsed(message), spec);
          const origin = section[3] === undefined ? null : Number(section[3]);
          if (origin !== null) {
            const length = section[4] === undefined ? content.length : Number(section[4]);
            content = content.subarray(origin, origin + length);
          }
          if (!kind.endsWith('.PEEK')) {
            markSeen = true;
          }
          const key = `${kind.startsWith('BINARY') ? 'BINARY' : 'BODY'}[${spec}]${origin !== null ? `<${origin}>` : ''}`;
          pieces.push(Buffer.concat([Buffer.from(`${key} `), serialize(content)]));
        }
      }
      if (markSeen && !sel.readOnly && !message.flags.has('\\Seen')) {
        this.host.store.updateFlags(sel.folder.path, message.uid, 'add', ['\\Seen'], this.id);
        this.host.recordSeenByFetch({
          session: this.id,
          folder: sel.folder.path,
          uid: message.uid,
        });
        if (!flagsReported) {
          pieces.push(Buffer.from(this.flagsItem(message)));
        }
      }
      if (this.condstore) {
        pieces.push(Buffer.from(`MODSEQ (${message.modseq})`));
      }
      const body: Buffer[] = [];
      pieces.forEach((p, i) => {
        if (i > 0) {
          body.push(Buffer.from(' '));
        }
        body.push(p);
      });
      this.untagged(`${seq} FETCH (`, Buffer.concat(body), ')');
      if (this.closed || this.muted) {
        return undefined;
      }
    }
    return undefined;
  }

  private sectionContent(root: MimePart, spec: string): Buffer {
    const match =
      /^((?:\d+\.)*\d+)?\.?(HEADER\.FIELDS\.NOT|HEADER\.FIELDS|HEADER|TEXT|MIME)?(?:\s*\((.*)\))?$/i.exec(
        spec.trim(),
      );
    if (!match) {
      throw new CommandError('BAD', 'Unsupported section');
    }
    const path = match[1] ? match[1].split('.').map(Number) : [];
    const what = (match[2] ?? '').toUpperCase();
    const fields = (match[3] ?? '')
      .split(/\s+/)
      .filter(Boolean)
      .map((f) => f.replace(/^"|"$/g, '').toLowerCase());
    let part: MimePart | null = path.length ? resolvePart(root, path) : root;
    if (!part) {
      return Buffer.alloc(0);
    }
    if (path.length && (what === 'HEADER' || what === 'TEXT' || what.startsWith('HEADER.FIELDS'))) {
      // n.HEADER / n.TEXT address the encapsulated message of a message/rfc822 part
      part = part.message ?? part;
    }
    switch (what) {
      case '':
        return path.length ? part.body : Buffer.concat([part.header, part.body]);
      case 'HEADER':
      case 'MIME':
        return part.header;
      case 'TEXT':
        return part.body;
      case 'HEADER.FIELDS':
      case 'HEADER.FIELDS.NOT': {
        const include = what === 'HEADER.FIELDS';
        const lines = part.headers
          .filter((h) => fields.includes(h.key) === include)
          .map((h) => h.raw);
        return Buffer.concat([...lines, Buffer.from('\r\n')]);
      }
      default:
        throw new CommandError('BAD', 'Unsupported section');
    }
  }

  /* --------------------------------------------------------------- SEARCH */

  private search(args: Token[], uidMode: boolean): string | undefined {
    const sel = this.requireSelected();
    let tokens = args;
    if (tokens[0]?.type === 'atom' && tokens[0].value.toUpperCase() === 'RETURN') {
      throw new CommandError('BAD', 'ESEARCH is not supported');
    }
    if (tokens[0]?.type === 'atom' && tokens[0].value.toUpperCase() === 'CHARSET') {
      tokens = tokens.slice(2);
    }
    const ctx: SearchContext = {
      usedModseq: false,
      maxUid: sel.view.length ? Math.max(...sel.view) : 0,
      maxSeq: sel.view.length,
    };
    const predicate = this.parseSearch(tokens, ctx);
    const hits: Array<{ message: FakeMessage; seq: number }> = [];
    sel.view.forEach((uid, index) => {
      const message = sel.folder.messages.find((m) => m.uid === uid);
      if (message && predicate(message, index + 1)) {
        hits.push({ message, seq: index + 1 });
      }
    });
    const numbers = hits.map((h) => (uidMode ? h.message.uid : h.seq));
    const modseq =
      ctx.usedModseq && hits.length
        ? ` (MODSEQ ${Math.max(...hits.map((h) => h.message.modseq))})`
        : '';
    this.untagged(`SEARCH${numbers.length ? ' ' + numbers.join(' ') : ''}${modseq}`);
    return undefined;
  }

  private parseSearch(tokens: Token[], ctx: SearchContext): SearchPredicate {
    const preds: SearchPredicate[] = [];
    let i = 0;
    const next = (): SearchPredicate => {
      const token = tokens[i++];
      if (!token) {
        throw new CommandError('BAD', 'Incomplete search');
      }
      if (token.type === 'list') {
        return this.parseSearch(token.items, ctx);
      }
      const word = tokenText(token);
      const upper = word.toUpperCase();
      const arg = (): string => tokenText(tokens[i++]);
      const flag =
        (name: string, want: boolean): SearchPredicate =>
        (m) =>
          m.flags.has(name) === want;
      const header =
        (name: string, needle: string): SearchPredicate =>
        (m) =>
          (headerValue(this.host.store.parsed(m).headers, name) ?? '')
            .toLowerCase()
            .includes(needle.toLowerCase());
      const dateHeader = (m: FakeMessage): number => {
        const value = headerValue(this.host.store.parsed(m).headers, 'date');
        const parsed = value ? Date.parse(value) : NaN;
        return Number.isNaN(parsed) ? m.internalDate.getTime() : parsed;
      };
      switch (upper) {
        case 'ALL':
          return () => true;
        case 'ANSWERED':
          return flag('\\Answered', true);
        case 'UNANSWERED':
          return flag('\\Answered', false);
        case 'DELETED':
          return flag('\\Deleted', true);
        case 'UNDELETED':
          return flag('\\Deleted', false);
        case 'DRAFT':
          return flag('\\Draft', true);
        case 'UNDRAFT':
          return flag('\\Draft', false);
        case 'FLAGGED':
          return flag('\\Flagged', true);
        case 'UNFLAGGED':
          return flag('\\Flagged', false);
        case 'SEEN':
          return flag('\\Seen', true);
        case 'UNSEEN':
          return flag('\\Seen', false);
        case 'NEW':
        case 'RECENT':
          return () => false;
        case 'OLD':
          return () => true;
        case 'KEYWORD': {
          const kw = arg();
          return flag(kw, true);
        }
        case 'UNKEYWORD': {
          const kw = arg();
          return flag(kw, false);
        }
        case 'BEFORE': {
          const d = parseSearchDate(arg());
          return (m) => utcDay(m.internalDate.getTime()) < d;
        }
        case 'ON': {
          const d = parseSearchDate(arg());
          return (m) => utcDay(m.internalDate.getTime()) === d;
        }
        case 'SINCE': {
          const d = parseSearchDate(arg());
          return (m) => utcDay(m.internalDate.getTime()) >= d;
        }
        case 'SENTBEFORE': {
          const d = parseSearchDate(arg());
          return (m) => utcDay(dateHeader(m)) < d;
        }
        case 'SENTON': {
          const d = parseSearchDate(arg());
          return (m) => utcDay(dateHeader(m)) === d;
        }
        case 'SENTSINCE': {
          const d = parseSearchDate(arg());
          return (m) => utcDay(dateHeader(m)) >= d;
        }
        case 'LARGER': {
          const n = Number(arg());
          return (m) => m.raw.length > n;
        }
        case 'SMALLER': {
          const n = Number(arg());
          return (m) => m.raw.length < n;
        }
        case 'FROM':
        case 'TO':
        case 'CC':
        case 'BCC':
        case 'SUBJECT': {
          const needle = arg();
          return header(upper.toLowerCase(), needle);
        }
        case 'HEADER': {
          const name = arg().toLowerCase();
          const needle = arg();
          return header(name, needle);
        }
        case 'BODY':
        case 'TEXT': {
          const needle = arg().toLowerCase();
          return (m) => m.raw.toString('utf8').toLowerCase().includes(needle);
        }
        case 'UID': {
          const contains = parseSequenceSet(arg(), ctx.maxUid);
          return (m) => contains(m.uid);
        }
        case 'MODSEQ': {
          this.requireCapability('CONDSTORE');
          let value = arg();
          if (!/^\d+$/.test(value)) {
            // entry-name and entry-type-req
            i++;
            value = arg();
          }
          const n = Number(value);
          ctx.usedModseq = true;
          this.condstore = true;
          return (m) => m.modseq >= n;
        }
        case 'NOT': {
          const inner = next();
          return (m, seq) => !inner(m, seq);
        }
        case 'OR': {
          const a = next();
          const b = next();
          return (m, seq) => a(m, seq) || b(m, seq);
        }
        default:
          if (isSequenceSet(word)) {
            const contains = parseSequenceSet(word, ctx.maxSeq);
            return (_m, seq) => contains(seq);
          }
          throw new CommandError('BAD', 'Unsupported search key');
      }
    };
    while (i < tokens.length) {
      preds.push(next());
    }
    if (preds.length === 0) {
      throw new CommandError('BAD', 'Empty search');
    }
    return (m, seq) => preds.every((p) => p(m, seq));
  }

  /* ---------------------------------------------------------------- STORE */

  private storeFlags(args: Token[], uidMode: boolean): string | undefined {
    const sel = this.requireSelected();
    if (sel.readOnly) {
      throw new CommandError('NO', 'Mailbox is read-only');
    }
    const set = tokenText(args[0]);
    let index = 1;
    let unchangedSince: number | null = null;
    const modifier = args[1];
    if (modifier?.type === 'list') {
      const name = tokenText(modifier.items[0]).toUpperCase();
      if (name !== 'UNCHANGEDSINCE') {
        throw new CommandError('BAD', 'Unsupported STORE modifier');
      }
      this.requireCapability('CONDSTORE');
      this.condstore = true;
      unchangedSince = Number(tokenText(modifier.items[1]));
      index = 2;
    }
    const operation = tokenText(args[index]).toUpperCase();
    const opMatch = /^([+-]?)FLAGS(\.SILENT)?$/.exec(operation);
    if (!opMatch) {
      throw new CommandError('BAD', 'Invalid STORE operation');
    }
    const flagTokens = args.slice(index + 1);
    const flags = flagTokens.flatMap((t) =>
      t.type === 'list' ? t.items.map((x) => tokenText(x)) : [tokenText(t)],
    );
    const mode = opMatch[1] === '+' ? 'add' : opMatch[1] === '-' ? 'remove' : 'set';
    const silent = Boolean(opMatch[2]);
    const modified: number[] = [];
    for (const { message, seq } of this.resolveSet(sel, set, uidMode)) {
      if (unchangedSince !== null && message.modseq > unchangedSince) {
        modified.push(uidMode ? message.uid : seq);
        continue;
      }
      this.host.store.updateFlags(sel.folder.path, message.uid, mode, flags, this.id);
      if (!silent) {
        this.untagged(
          `${seq} FETCH (${uidMode ? `UID ${message.uid} ` : ''}${this.flagsItem(message)}${this.modseqItem(message)})`,
        );
      }
    }
    if (modified.length) {
      return `[MODIFIED ${formatSequenceSet(modified)}] Conditional STORE failed`;
    }
    return undefined;
  }

  /* ----------------------------------------------------------- COPY/MOVE */

  private copyOrMove(args: Token[], uidMode: boolean, move: boolean): string | undefined {
    const sel = this.requireSelected();
    if (move && sel.readOnly) {
      throw new CommandError('NO', 'Mailbox is read-only');
    }
    const set = tokenText(args[0]);
    const destination = this.host.store.getFolder(decodeMailboxName(tokenText(args[1])));
    if (!destination) {
      throw new CommandError('NO', 'Destination does not exist', 'TRYCREATE');
    }
    const selection = this.resolveSet(sel, set, uidMode);
    const pairs = this.host.store.copy(
      sel.folder.path,
      selection.map((s) => s.message.uid),
      destination.path,
      this.id,
    );
    const copyUid =
      pairs.length && this.host.hasCapability('UIDPLUS')
        ? `[COPYUID ${destination.uidValidity} ${formatSequenceSet(pairs.map((p) => p[0]))} ${formatSequenceSet(pairs.map((p) => p[1]))}] `
        : '';
    if (!move) {
      return `${copyUid}COPY completed`;
    }
    if (copyUid) {
      this.untagged(`OK ${copyUid}Moved`);
    }
    this.host.store.expunge(
      sel.folder.path,
      pairs.map((p) => p[0]),
      this.id,
    );
    return 'MOVE completed';
  }

  /* --------------------------------------------------------------- APPEND */

  private append(args: Token[]): string | undefined {
    this.requireAuth();
    const folder = this.host.store.getFolder(decodeMailboxName(tokenText(args[0])));
    const message = args[args.length - 1];
    if (args.length < 2 || message?.type !== 'string') {
      throw new CommandError('BAD', 'APPEND needs a message literal');
    }
    let flags: string[] = [];
    let date: Date | undefined;
    for (const token of args.slice(1, -1)) {
      if (token.type === 'list') {
        flags = token.items.map((t) => tokenText(t));
      } else {
        date = parseDateTime(tokenText(token));
      }
    }
    if (!folder) {
      throw new CommandError('NO', 'Mailbox does not exist', 'TRYCREATE');
    }
    const added = this.host.store.addMessage(
      folder.path,
      tokenBytes(message),
      { flags, ...(date ? { internalDate: date } : {}) },
      this.id,
    );
    if (this.host.hasCapability('UIDPLUS')) {
      return `[APPENDUID ${folder.uidValidity} ${added.uid}] APPEND completed`;
    }
    return undefined;
  }

  /* -------------------------------------------------------------- EXPUNGE */

  private expunge(uidSet: string | null): string | undefined {
    const sel = this.requireSelected();
    if (sel.readOnly) {
      throw new CommandError('NO', 'Mailbox is read-only');
    }
    let candidates = sel.folder.messages.filter((m) => m.flags.has('\\Deleted'));
    if (uidSet !== null) {
      const max = sel.view.length ? Math.max(...sel.view) : 0;
      const contains = parseSequenceSet(uidSet, max);
      candidates = candidates.filter((m) => contains(m.uid));
    }
    this.host.store.expunge(
      sel.folder.path,
      candidates.map((m) => m.uid),
      this.id,
    );
    return undefined;
  }

  private closeMailbox(expungeDeleted: boolean): string | undefined {
    const sel = this.requireSelected();
    this.selected = null;
    this.pending = [];
    if (expungeDeleted && !sel.readOnly) {
      this.host.store.expunge(
        sel.folder.path,
        sel.folder.messages.filter((m) => m.flags.has('\\Deleted')).map((m) => m.uid),
        this.id,
      );
    }
    return undefined;
  }

  /* ----------------------------------------------------------------- IDLE */

  private async idle(): Promise<string | undefined> {
    this.requireAuth();
    this.requireCapability('IDLE');
    this.write('+ idling\r\n');
    this.idling = true;
    this.flush();
    const line = await this.waitForLine();
    this.idling = false;
    if (line.trim().toUpperCase() !== 'DONE') {
      throw new CommandError('BAD', 'Expected DONE');
    }
    return 'IDLE terminated';
  }
}

type SearchPredicate = (message: FakeMessage, seq: number) => boolean;
interface SearchContext {
  usedModseq: boolean;
  maxUid: number;
  maxSeq: number;
}

function escapeRegex(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\/]/g, '\\$&');
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** Renders arguments for the command log; literals appear as their size only. */
function renderArgs(tokens: Token[]): string {
  return tokens
    .map((t) => {
      if (t.type === 'atom') {
        return t.value;
      }
      if (t.type === 'string') {
        return t.value.length > 200 || t.value.includes(0x0a)
          ? `{${t.value.length}}`
          : JSON.stringify(t.value.toString('utf8'));
      }
      return `(${renderArgs(t.items)})`;
    })
    .join(' ');
}
