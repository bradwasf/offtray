/**
 * Control protocol for the fakes: newline-delimited JSON requests and replies,
 * independent of the transport. `src/cli.ts` wires it to stdin and stdout; the
 * README documents every method. One `FakeControl` owns every PKI and server a
 * client creates and closes them all on `reset` or `shutdown`.
 *
 * Request:  { "id": <number|string>, "method": "<name>", "params": { ... } }
 * Success:  { "id": ..., "ok": true,  "result": ... }
 * Failure:  { "id": ..., "ok": false, "error": { "code": "...", "message": "..." } }
 */
import type { SecureVersion } from 'node:tls';
import pkg from '../package.json' with { type: 'json' };
import { createTestPki, type TestCertificateVariant, type TestPki } from './pki';
import {
  FakeImapServer,
  THROTTLE_LIMIT,
  throttleBackoff,
  type ImapFaultAction,
  type FakeTlsConfig,
} from './imap/server';
import type { FakeFolder, FakeMessage, SpecialUse } from './imap/store';
import {
  FakeSmtpServer,
  type FakeSmtpTlsConfig,
  type SmtpFaults,
  type SmtpReply,
} from './smtp/server';

export const PROTOCOL_VERSION = 1;

export type RpcErrorCode =
  'parse_error' | 'invalid_request' | 'unknown_method' | 'invalid_params' | 'not_found' | 'failed';

export class RpcError extends Error {
  constructor(
    readonly code: RpcErrorCode,
    message: string,
  ) {
    super(message);
  }
}

type Params = Record<string, unknown>;
type Handler = (params: Params) => unknown;

const invalid = (message: string): RpcError => new RpcError('invalid_params', message);

/* -------------------------------------------------------- param readers */

function isObject(value: unknown): value is Params {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function reqString(p: Params, key: string): string {
  const v = p[key];
  if (typeof v !== 'string') throw invalid(`"${key}" must be a string`);
  return v;
}

function optString(p: Params, key: string): string | undefined {
  return p[key] === undefined || p[key] === null ? undefined : reqString(p, key);
}

function optInt(
  p: Params,
  key: string,
  min = 0,
  max = Number.MAX_SAFE_INTEGER,
): number | undefined {
  const v = p[key];
  if (v === undefined || v === null) return undefined;
  if (typeof v !== 'number' || !Number.isInteger(v) || v < min || v > max) {
    throw invalid(`"${key}" must be an integer between ${min} and ${max}`);
  }
  return v;
}

function reqInt(p: Params, key: string, min = 0, max = Number.MAX_SAFE_INTEGER): number {
  const v = optInt(p, key, min, max);
  if (v === undefined) throw invalid(`"${key}" is required`);
  return v;
}

function optBool(p: Params, key: string): boolean | undefined {
  const v = p[key];
  if (v === undefined || v === null) return undefined;
  if (typeof v !== 'boolean') throw invalid(`"${key}" must be a boolean`);
  return v;
}

function optStringList(p: Params, key: string): string[] | undefined {
  const v = p[key];
  if (v === undefined || v === null) return undefined;
  if (!Array.isArray(v) || !v.every((x) => typeof x === 'string')) {
    throw invalid(`"${key}" must be an array of strings`);
  }
  return v;
}

function reqStringList(p: Params, key: string): string[] {
  const v = optStringList(p, key);
  if (v === undefined) throw invalid(`"${key}" is required`);
  return v;
}

function optObject(p: Params, key: string): Params | undefined {
  const v = p[key];
  if (v === undefined || v === null) return undefined;
  if (!isObject(v)) throw invalid(`"${key}" must be an object`);
  return v;
}

function reqObject(p: Params, key: string): Params {
  const v = optObject(p, key);
  if (v === undefined) throw invalid(`"${key}" is required`);
  return v;
}

/** Strict standard base64 (padding required, no whitespace). Empty string is valid. */
function decodeBase64(value: string, key: string): Buffer {
  if (value.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(value)) {
    throw invalid(`"${key}" must be standard base64 with padding`);
  }
  return Buffer.from(value, 'base64');
}

function reqBase64(p: Params, key: string): Buffer {
  return decodeBase64(reqString(p, key), key);
}

function optDate(p: Params, key: string): Date | undefined {
  const v = p[key];
  if (v === undefined || v === null) return undefined;
  const date = typeof v === 'number' || typeof v === 'string' ? new Date(v) : new Date(Number.NaN);
  if (Number.isNaN(date.getTime())) {
    throw invalid(`"${key}" must be an ISO 8601 string or epoch milliseconds`);
  }
  return date;
}

const SPECIAL_USE = ['All', 'Archive', 'Drafts', 'Flagged', 'Junk', 'Sent', 'Trash'] as const;

function optSpecialUse(p: Params, key: string): SpecialUse | null | undefined {
  const v = p[key];
  if (v === undefined) return undefined;
  if (v === null) return null;
  if (typeof v !== 'string') throw invalid(`"${key}" must be a string or null`);
  const name = v.replace(/^\\/, '');
  const match = SPECIAL_USE.find((s) => s.toLowerCase() === name.toLowerCase());
  if (!match)
    throw invalid(`"${key}" must be one of ${SPECIAL_USE.map((s) => `\\${s}`).join(', ')}`);
  return `\\${match}` as SpecialUse;
}

const TLS_VERSIONS = ['TLSv1', 'TLSv1.1', 'TLSv1.2', 'TLSv1.3'] as const;

function optTlsVersion(p: Params, key: string): SecureVersion | undefined {
  const v = optString(p, key);
  if (v === undefined) return undefined;
  const match = TLS_VERSIONS.find((t) => t === v);
  if (!match) throw invalid(`"${key}" must be one of ${TLS_VERSIONS.join(', ')}`);
  return match;
}

const PKI_VARIANTS: readonly TestCertificateVariant[] = [
  'valid',
  'expired',
  'wrong-hostname',
  'untrusted-ca',
  'self-signed',
];

function userList(p: Params): Array<{ username: string; password: string }> | undefined {
  const v = p.users;
  if (v === undefined || v === null) return undefined;
  if (!Array.isArray(v) || v.length === 0) throw invalid('"users" must be a non-empty array');
  return v.map((u: unknown) => {
    if (!isObject(u)) throw invalid('"users" entries must be { username, password }');
    return { username: reqString(u, 'username'), password: reqString(u, 'password') };
  });
}

function smtpReply(p: Params): SmtpReply {
  const message = optString(p, 'message');
  return { code: reqInt(p, 'code', 400, 599), ...(message === undefined ? {} : { message }) };
}

/* ----------------------------------------------------------- the control */

interface ImapEntry {
  kind: 'imap';
  server: FakeImapServer;
  tlsMode: string;
  faults: Map<string, () => void>;
}
interface SmtpEntry {
  kind: 'smtp';
  server: FakeSmtpServer;
  tlsMode: string;
}

const iso = (d: Date): string => d.toISOString();

function messageJson(m: FakeMessage, includeRaw: boolean) {
  return {
    uid: m.uid,
    flags: [...m.flags].sort(),
    internalDate: iso(m.internalDate),
    size: m.raw.length,
    modseq: m.modseq,
    ...(includeRaw ? { rawBase64: m.raw.toString('base64') } : {}),
  };
}

function folderJson(f: FakeFolder) {
  return {
    path: f.path,
    specialUse: f.specialUse,
    selectable: f.selectable,
    subscribed: f.subscribed,
    uidValidity: f.uidValidity,
    uidNext: f.uidNext,
    highestModseq: f.highestModseq,
    messageCount: f.messages.length,
  };
}

export class FakeControl {
  private readonly pkis = new Map<string, TestPki>();
  private readonly servers = new Map<string, ImapEntry | SmtpEntry>();
  private counter = 0;
  private readonly handlers: Map<string, Handler>;

  constructor() {
    this.handlers = new Map(Object.entries(this.buildHandlers()));
  }

  /** Names of every method, sorted. */
  get methods(): string[] {
    return [...this.handlers.keys()].sort();
  }

  /** Runs one method. Throws `RpcError` for client mistakes. */
  async call(method: string, params: Params): Promise<unknown> {
    const handler = this.handlers.get(method);
    if (!handler) throw new RpcError('unknown_method', `unknown method "${method}"`);
    try {
      return await handler(params);
    } catch (error) {
      if (error instanceof RpcError) throw error;
      throw new RpcError('failed', error instanceof Error ? error.message : String(error));
    }
  }

  /**
   * One protocol line in, one reply line out (without the trailing newline).
   * Returns `null` for a blank line. Never throws.
   */
  async handleLine(line: string): Promise<string | null> {
    if (line.trim() === '') return null;
    const fail = (id: unknown, code: RpcErrorCode, message: string) =>
      JSON.stringify({ id, ok: false, error: { code, message } });
    let request: unknown;
    try {
      request = JSON.parse(line);
    } catch (error) {
      const detail = error instanceof Error ? error.message : 'invalid JSON';
      return fail(null, 'parse_error', `invalid JSON: ${detail}`);
    }
    if (!isObject(request)) return fail(null, 'invalid_request', 'a request must be a JSON object');
    const id = request.id;
    const validId = typeof id === 'string' || (typeof id === 'number' && Number.isFinite(id));
    if (!validId) return fail(null, 'invalid_request', '"id" must be a number or a string');
    if (typeof request.method !== 'string' || request.method === '') {
      return fail(id, 'invalid_request', '"method" must be a non-empty string');
    }
    const params = request.params ?? {};
    if (!isObject(params)) return fail(id, 'invalid_params', '"params" must be an object');
    try {
      const result = await this.call(request.method, params);
      return JSON.stringify({ id, ok: true, result: result ?? {} });
    } catch (error) {
      if (error instanceof RpcError) return fail(id, error.code, error.message);
      return fail(id, 'failed', error instanceof Error ? error.message : String(error));
    }
  }

  /** Stops every server and forgets every PKI. Handles are never reused. */
  async reset(): Promise<{ stopped: { imap: number; smtp: number } }> {
    const stopped = { imap: 0, smtp: 0 };
    const entries = [...this.servers.values()];
    this.servers.clear();
    this.pkis.clear();
    for (const entry of entries) {
      await entry.server.close().catch(() => undefined);
      stopped[entry.kind] += 1;
    }
    return { stopped };
  }

  /* ------------------------------------------------------------ plumbing */

  private nextId(prefix: string): string {
    this.counter += 1;
    return `${prefix}-${this.counter}`;
  }

  private imap(p: Params): ImapEntry {
    const id = reqString(p, 'server');
    const entry = this.servers.get(id);
    if (!entry || entry.kind !== 'imap') throw new RpcError('not_found', `no IMAP server "${id}"`);
    return entry;
  }

  private smtp(p: Params): SmtpEntry {
    const id = reqString(p, 'server');
    const entry = this.servers.get(id);
    if (!entry || entry.kind !== 'smtp') throw new RpcError('not_found', `no SMTP server "${id}"`);
    return entry;
  }

  private tls(p: Params): FakeTlsConfig & FakeSmtpTlsConfig {
    const tls = reqObject(p, 'tls');
    const mode = reqString(tls, 'mode');
    if (mode === 'plaintext') return { mode: 'plaintext' };
    if (mode !== 'implicit' && mode !== 'starttls') {
      throw invalid('"tls.mode" must be "implicit", "starttls" or "plaintext"');
    }
    const pkiId = reqString(tls, 'pki');
    const pki = this.pkis.get(pkiId);
    if (!pki) throw new RpcError('not_found', `no PKI "${pkiId}"`);
    const minVersion = optTlsVersion(tls, 'minVersion');
    const maxVersion = optTlsVersion(tls, 'maxVersion');
    const ecdhCurve = optString(tls, 'ecdhCurve');
    return {
      mode,
      key: pki.serverKeyPem,
      cert: pki.serverCertPem,
      ...(minVersion ? { minVersion } : {}),
      ...(maxVersion ? { maxVersion } : {}),
      ...(ecdhCurve ? { ecdhCurve } : {}),
    };
  }

  private imapFaultAction(p: Params): ImapFaultAction {
    const type = reqString(p, 'type');
    switch (type) {
      case 'respond': {
        const status = reqString(p, 'status');
        if (status !== 'NO' && status !== 'BAD') throw invalid('"action.status" must be NO or BAD');
        const code = optString(p, 'code');
        const text = optString(p, 'text');
        return {
          type,
          status,
          ...(code === undefined ? {} : { code }),
          ...(text === undefined ? {} : { text }),
        };
      }
      case 'bye': {
        const text = optString(p, 'text');
        return { type, ...(text === undefined ? {} : { text }) };
      }
      case 'drop': {
        const afterUntagged = optInt(p, 'afterUntagged');
        return { type, ...(afterUntagged === undefined ? {} : { afterUntagged }) };
      }
      case 'delay':
        return { type, ms: reqInt(p, 'ms') };
      case 'throttle':
        return THROTTLE_LIMIT;
      case 'throttleBackoff':
        return throttleBackoff(reqInt(p, 'ms'));
      default:
        throw invalid(
          '"action.type" must be respond, bye, drop, delay, throttle or throttleBackoff',
        );
    }
  }

  private addFault(
    entry: ImapEntry,
    rule: {
      command: string;
      match?: (args: string) => boolean;
      times: number;
      action: ImapFaultAction;
    },
  ): string {
    const id = this.nextId('fault');
    const remove = entry.server.injectFault(rule);
    entry.faults.set(id, remove);
    return id;
  }

  private startPki = async (p: Params) => {
    const variant = (optString(p, 'variant') ?? 'valid') as TestCertificateVariant;
    if (!PKI_VARIANTS.includes(variant)) {
      throw invalid(`"variant" must be one of ${PKI_VARIANTS.join(', ')}`);
    }
    const hostnames = optStringList(p, 'hostnames');
    if (hostnames !== undefined && hostnames.length === 0) throw invalid('"hostnames" is empty');
    const pki = await createTestPki({ ...(hostnames ? { hostnames } : {}), variant });
    const id = this.nextId('pki');
    this.pkis.set(id, pki);
    return {
      pki: id,
      variant: pki.variant,
      hostnames: pki.hostnames,
      caCertPem: pki.caCertPem,
      serverCertPem: pki.serverCertPem,
    };
  };

  /* ------------------------------------------------------------ handlers */

  private buildHandlers(): Record<string, Handler> {
    return {
      ping: () => ({ pong: true }),
      version: () => ({
        name: pkg.name,
        version: pkg.version,
        protocolVersion: PROTOCOL_VERSION,
        node: process.version,
      }),
      methods: () => ({ methods: this.methods }),
      reset: () => this.reset(),

      'pki.create': this.startPki,

      /* ----------------------------------------------------------- IMAP */
      'imap.start': async (p) => {
        const tls = this.tls(p);
        const users = userList(p);
        const capabilities = optStringList(p, 'capabilities');
        const loginDisabledBeforeTls = optBool(p, 'loginDisabledBeforeTls');
        const delimiter = optString(p, 'delimiter');
        const defaultFolders = optBool(p, 'defaultFolders');
        const folders = p.folders;
        if (folders !== undefined && !Array.isArray(folders))
          throw invalid('"folders" must be an array');
        const server = new FakeImapServer({
          tls,
          ...(users ? { users } : {}),
          ...(capabilities ? { capabilities } : {}),
          ...(loginDisabledBeforeTls === undefined ? {} : { loginDisabledBeforeTls }),
          ...(delimiter === undefined ? {} : { delimiter }),
          ...(defaultFolders === undefined ? {} : { defaultFolders }),
        });
        server.enableCapability(...(optStringList(p, 'enableCapabilities') ?? []));
        server.disableCapability(...(optStringList(p, 'disableCapabilities') ?? []));
        for (const f of (folders ?? []) as unknown[]) {
          if (!isObject(f))
            throw invalid('"folders" entries must be { path, specialUse?, selectable? }');
          const specialUse = optSpecialUse(f, 'specialUse');
          const selectable = optBool(f, 'selectable');
          server.createFolder(reqString(f, 'path'), {
            ...(specialUse === undefined ? {} : { specialUse }),
            ...(selectable === undefined ? {} : { selectable }),
          });
        }
        const { host, port } = await server.listen();
        const id = this.nextId('imap');
        this.servers.set(id, { kind: 'imap', server, tlsMode: tls.mode, faults: new Map() });
        return {
          server: id,
          host,
          port,
          tlsMode: tls.mode,
          capabilities: [...server.capabilities],
          delimiter: server.store.delimiter,
        };
      },
      'imap.stop': async (p) => {
        const entry = this.imap(p);
        this.servers.delete(reqString(p, 'server'));
        await entry.server.close();
        return {};
      },
      'imap.addMessage': (p) => {
        const { server } = this.imap(p);
        const flags = optStringList(p, 'flags');
        const internalDate = optDate(p, 'internalDate');
        const folder = reqString(p, 'folder');
        const message = server.addMessage(folder, reqBase64(p, 'rawBase64'), {
          ...(flags ? { flags } : {}),
          ...(internalDate ? { internalDate } : {}),
        });
        const f = server.store.requireFolder(folder);
        return {
          uid: message.uid,
          modseq: message.modseq,
          uidValidity: f.uidValidity,
          uidNext: f.uidNext,
        };
      },
      'imap.removeMessage': (p) => {
        const { server } = this.imap(p);
        const removed = server.store.expunge(reqString(p, 'folder'), [reqInt(p, 'uid', 1)]);
        return { removed: removed.length > 0 };
      },
      'imap.setFlags': (p) => {
        const { server } = this.imap(p);
        const mode = optString(p, 'mode') ?? 'set';
        if (mode !== 'set' && mode !== 'add' && mode !== 'remove') {
          throw invalid('"mode" must be set, add or remove');
        }
        const changed = server.store.updateFlags(
          reqString(p, 'folder'),
          reqInt(p, 'uid', 1),
          mode,
          reqStringList(p, 'flags'),
        );
        return { changed };
      },
      'imap.createFolder': (p) => {
        const { server } = this.imap(p);
        const specialUse = optSpecialUse(p, 'specialUse');
        const selectable = optBool(p, 'selectable');
        server.createFolder(reqString(p, 'path'), {
          ...(specialUse === undefined ? {} : { specialUse }),
          ...(selectable === undefined ? {} : { selectable }),
        });
        return {};
      },
      'imap.renameFolder': (p) => {
        this.imap(p).server.renameFolder(reqString(p, 'from'), reqString(p, 'to'));
        return {};
      },
      'imap.deleteFolder': (p) => {
        this.imap(p).server.deleteFolder(reqString(p, 'path'));
        return {};
      },
      'imap.bumpUidValidity': (p) => ({
        uidValidity: this.imap(p).server.bumpUidValidity(reqString(p, 'path')),
      }),
      'imap.setCapabilities': (p) => {
        const { server } = this.imap(p);
        server.setCapabilities(reqStringList(p, 'capabilities'));
        return { capabilities: [...server.capabilities] };
      },
      'imap.enableCapability': (p) => {
        const { server } = this.imap(p);
        server.enableCapability(...reqStringList(p, 'names'));
        return { capabilities: [...server.capabilities] };
      },
      'imap.disableCapability': (p) => {
        const { server } = this.imap(p);
        server.disableCapability(...reqStringList(p, 'names'));
        return { capabilities: [...server.capabilities] };
      },
      'imap.setPassword': (p) => {
        this.imap(p).server.setPassword(reqString(p, 'username'), reqString(p, 'password'));
        return {};
      },
      'imap.dropConnections': (p) => {
        this.imap(p).server.dropConnections();
        return {};
      },
      'imap.setResponseDelay': (p) => {
        this.imap(p).server.responseDelayMs = reqInt(p, 'ms');
        return {};
      },
      'imap.injectFault': (p) => {
        const entry = this.imap(p);
        const command = reqString(p, 'command').trim();
        if (command === '') throw invalid('"command" must not be empty');
        const contains = optString(p, 'argsContains');
        const regex = optString(p, 'argsRegex');
        let pattern: RegExp | undefined;
        if (regex !== undefined) {
          try {
            pattern = new RegExp(regex, 'i');
          } catch {
            throw invalid('"argsRegex" is not a valid regular expression');
          }
        }
        const times =
          p.times === undefined ? 1 : p.times === null ? Infinity : reqInt(p, 'times', 1);
        const match =
          contains === undefined && pattern === undefined
            ? undefined
            : (args: string) =>
                (contains === undefined || args.toLowerCase().includes(contains.toLowerCase())) &&
                (pattern === undefined || pattern.test(args));
        const faultId = this.addFault(entry, {
          command,
          ...(match ? { match } : {}),
          times,
          action: this.imapFaultAction(reqObject(p, 'action')),
        });
        return { faultId };
      },
      'imap.failAuth': (p) => {
        const entry = this.imap(p);
        const times =
          p.times === undefined ? 1 : p.times === null ? Infinity : reqInt(p, 'times', 1);
        const action: ImapFaultAction = {
          type: 'respond',
          status: 'NO',
          code: 'AUTHENTICATIONFAILED',
          text: optString(p, 'text') ?? 'Authentication failed',
        };
        return {
          faultIds: ['LOGIN', 'AUTHENTICATE'].map((command) =>
            this.addFault(entry, { command, times, action }),
          ),
        };
      },
      'imap.removeFault': (p) => {
        const entry = this.imap(p);
        const id = reqString(p, 'faultId');
        const remove = entry.faults.get(id);
        entry.faults.delete(id);
        remove?.();
        return { removed: remove !== undefined };
      },
      'imap.clearFaults': (p) => {
        const entry = this.imap(p);
        entry.server.clearFaults();
        entry.faults.clear();
        return {};
      },
      'imap.commandLog': (p) => {
        const { server } = this.imap(p);
        const command = optString(p, 'command');
        const entries = command ? server.commands(command) : server.commands();
        if (optBool(p, 'clear')) server.commandLog.length = 0;
        return { entries };
      },
      'imap.flagSettingFetches': (p) => ({ entries: this.imap(p).server.flagSettingFetches() }),
      'imap.globalExpunges': (p) => ({ entries: this.imap(p).server.globalExpunges() }),
      'imap.seenByFetch': (p) => ({ entries: [...this.imap(p).server.seenByFetch] }),
      'imap.authLog': (p) => ({ entries: [...this.imap(p).server.authLog] }),
      'imap.clearLogs': (p) => {
        this.imap(p).server.clearLogs();
        return {};
      },
      'imap.stats': (p) => {
        const { server, tlsMode } = this.imap(p);
        return {
          port: server.port,
          tlsMode,
          connectionCount: server.connectionCount,
          openSessions: server.openSessions,
          responseDelayMs: server.responseDelayMs,
          capabilities: [...server.capabilities],
        };
      },
      'imap.folders': (p) => ({ folders: this.imap(p).server.store.listFolders().map(folderJson) }),
      'imap.messages': (p) => {
        const { server } = this.imap(p);
        const path = reqString(p, 'folder');
        const folder = server.store.requireFolder(path);
        const includeRaw = optBool(p, 'includeRaw') ?? false;
        return {
          ...folderJson(folder),
          messages: folder.messages.map((m) => messageJson(m, includeRaw)),
        };
      },

      /* ----------------------------------------------------------- SMTP */
      'smtp.start': async (p) => {
        const tls = this.tls(p);
        const users = userList(p);
        const server = new FakeSmtpServer({ tls, ...(users ? { users } : {}) });
        const { host, port } = await server.listen();
        const id = this.nextId('smtp');
        this.servers.set(id, { kind: 'smtp', server, tlsMode: tls.mode });
        return { server: id, host, port, tlsMode: tls.mode };
      },
      'smtp.stop': async (p) => {
        const entry = this.smtp(p);
        this.servers.delete(reqString(p, 'server'));
        await entry.server.close();
        return {};
      },
      'smtp.setFaults': (p) => {
        const { server } = this.smtp(p);
        const f = reqObject(p, 'faults');
        const faults: SmtpFaults = {};
        const mailFrom = optObject(f, 'mailFrom');
        if (mailFrom) faults.mailFrom = smtpReply(mailFrom);
        const rcptTo = optObject(f, 'rcptTo');
        if (rcptTo) {
          const addresses = optStringList(rcptTo, 'addresses')?.map((a) => a.toLowerCase());
          const contains = optString(rcptTo, 'addressContains')?.toLowerCase();
          const filtered = addresses !== undefined || contains !== undefined;
          faults.rcptTo = {
            ...smtpReply(rcptTo),
            ...(filtered
              ? {
                  match: (address: string) => {
                    const a = address.toLowerCase();
                    return (
                      (addresses?.includes(a) ?? false) ||
                      (contains !== undefined && a.includes(contains))
                    );
                  },
                }
              : {}),
          };
        }
        const data = optObject(f, 'data');
        if (data) faults.data = smtpReply(data);
        const dropAfterData = optBool(f, 'dropAfterData');
        if (dropAfterData !== undefined) faults.dropAfterData = dropAfterData;
        const dropDuringData = optBool(f, 'dropDuringData');
        if (dropDuringData !== undefined) faults.dropDuringData = dropDuringData;
        const delayMs = optInt(f, 'delayMs');
        if (delayMs !== undefined) faults.delayMs = delayMs;
        const dataReplyDelayMs = optInt(f, 'dataReplyDelayMs');
        if (dataReplyDelayMs !== undefined) faults.dataReplyDelayMs = dataReplyDelayMs;
        server.faults = faults;
        return {};
      },
      'smtp.clearFaults': (p) => {
        this.smtp(p).server.faults = {};
        return {};
      },
      'smtp.dropConnections': (p) => {
        this.smtp(p).server.dropConnections();
        return {};
      },
      'smtp.messages': (p) => {
        const { server } = this.smtp(p);
        const messages = server.messages.map((m, index) => ({
          index,
          mailFrom: m.mailFrom,
          rcptTo: [...m.rcptTo],
          user: m.user,
          secure: m.secure,
          finalReplySent: m.finalReplySent,
          rawBase64: m.raw.toString('base64'),
        }));
        if (optBool(p, 'clear')) server.messages.length = 0;
        return { messages };
      },
      'smtp.authLog': (p) => ({ entries: [...this.smtp(p).server.authLog] }),
      'smtp.clearLogs': (p) => {
        const { server } = this.smtp(p);
        server.messages.length = 0;
        server.authLog.length = 0;
        return {};
      },
      'smtp.stats': (p) => {
        const { server, tlsMode } = this.smtp(p);
        return {
          port: server.port,
          tlsMode,
          connectionCount: server.connectionCount,
          messageCount: server.messages.length,
        };
      },
    };
  }
}
