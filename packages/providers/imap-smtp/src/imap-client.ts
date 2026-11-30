/**
 * IMAP connections through imapflow, with sockets owned by this package:
 * the transport connects to the pre-validated address and applies the TLS
 * policy itself, whatever imapflow passes. Debug logging stays off.
 */
import net from 'node:net';
import tls, { type ConnectionOptions, type TLSSocket } from 'node:tls';
import { ImapFlow, type ImapFlowOptions } from 'imapflow';
import { ProviderError, type TlsInfo } from '@shm/contracts';
import type { ImapSmtpCredentials, Timeouts } from './config';
import { guarded, Mutex, throwIfAborted } from './concurrency';
import type { ValidatedEndpoint } from './endpoint-policy';
import { imapError } from './errors';
import { describeTlsSocket } from './tls-policy';

type ImapTransport = NonNullable<ImapFlowOptions['transport']>;

/** Progress of one connection attempt, for step-by-step diagnostics. */
export interface TransportState {
  tcpConnected: boolean;
  tlsEstablished: boolean;
  tlsSocket: TLSSocket | null;
}

function createTransport(
  endpoint: ValidatedEndpoint,
  tlsOptions: ConnectionOptions,
  state: TransportState,
): ImapTransport {
  return {
    connect(options, onConnect) {
      if (options.secure) {
        const socket = tls.connect(
          { ...tlsOptions, host: endpoint.address, port: endpoint.port },
          () => {
            state.tlsEstablished = true;
            state.tlsSocket = socket;
            onConnect();
          },
        );
        socket.once('connect', () => {
          state.tcpConnected = true;
        });
        return socket;
      }
      const socket = net.connect({ host: endpoint.address, port: endpoint.port }, () => {
        state.tcpConnected = true;
        onConnect();
      });
      return socket;
    },
    upgrade(socket, _options, onSecure) {
      const secure = tls.connect({ ...tlsOptions, socket }, () => {
        state.tlsEstablished = true;
        state.tlsSocket = secure;
        onSecure();
      });
      return secure;
    },
  };
}

export interface OpenImapOptions {
  endpoint: ValidatedEndpoint;
  tlsOptions: ConnectionOptions;
  credentials: ImapSmtpCredentials;
  timeouts: Timeouts;
  maxIdleTimeMs?: number;
}

export interface OpenedImap {
  client: ImapFlow;
  tlsInfo: TlsInfo | null;
  state: TransportState;
}

/** Opens and authenticates one IMAP connection. Rejects with a ProviderError. */
export async function openImap(options: OpenImapOptions, signal: AbortSignal): Promise<OpenedImap> {
  throwIfAborted(signal);
  const state: TransportState = { tcpConnected: false, tlsEstablished: false, tlsSocket: null };
  const { endpoint, timeouts } = options;
  const client = new ImapFlow({
    host: endpoint.address,
    port: endpoint.port,
    secure: endpoint.security === 'tls',
    ...(endpoint.security === 'starttls' ? { doSTARTTLS: true } : {}),
    tls: options.tlsOptions,
    auth: { user: options.credentials.username, pass: options.credentials.password },
    transport: createTransport(endpoint, options.tlsOptions, state),
    logger: false,
    emitLogs: false,
    logRaw: false,
    disableAutoIdle: true,
    disableCompression: true,
    disableBinary: true,
    qresync: false,
    connectionTimeout: timeouts.connectMs,
    greetingTimeout: timeouts.greetingMs,
    socketTimeout: timeouts.socketMs,
    ...(options.maxIdleTimeMs ? { maxIdleTime: options.maxIdleTimeMs } : {}),
  });
  // Errors after connect() settles surface as 'error' events; operations then fail on their own.
  client.on('error', () => undefined);
  try {
    await guarded(client.connect(), signal, timeouts.connectMs + timeouts.greetingMs, () =>
      client.close(),
    );
  } catch (err) {
    client.close();
    throw imapError(err);
  }
  if (!state.tlsEstablished || !client.secureConnection) {
    // Defence in depth: imapflow must never have authenticated without TLS.
    client.close();
    throw new ProviderError('tls', 'A secure connection could not be established', {
      diagnostic: 'tls:not-secure',
    });
  }
  return { client, tlsInfo: state.tlsSocket ? describeTlsSocket(state.tlsSocket) : null, state };
}

/**
 * One long-lived IMAP connection used serially: every operation holds the
 * mutex, so folder selection is never interleaved. Reconnects lazily.
 */
export class ImapConnection {
  private current: OpenedImap | null = null;
  private readonly mutex = new Mutex();
  private closed = false;

  constructor(
    private readonly open: (signal: AbortSignal) => Promise<OpenedImap>,
    private readonly timeouts: Timeouts,
  ) {}

  get tlsInfo(): TlsInfo | null {
    return this.current?.tlsInfo ?? null;
  }

  get client(): ImapFlow | null {
    return this.current?.client ?? null;
  }

  private alive(): OpenedImap | null {
    const current = this.current;
    if (current && current.client.usable) {
      return current;
    }
    if (current) {
      current.client.close();
      this.current = null;
    }
    return null;
  }

  private async ensure(signal: AbortSignal): Promise<OpenedImap> {
    const existing = this.alive();
    if (existing) {
      return existing;
    }
    this.closed = false;
    const opened = await this.open(signal);
    opened.client.on('close', () => {
      if (this.current === opened) {
        this.current = null;
      }
    });
    this.current = opened;
    return opened;
  }

  /** Connects (if needed) under the mutex. */
  async connect(signal: AbortSignal): Promise<OpenedImap> {
    return this.mutex.run(() => this.ensure(signal));
  }

  /**
   * Runs `fn` with exclusive use of the connection, bounded by the operation
   * timeout and the abort signal. On cancellation the connection is dropped,
   * because its protocol state is unknown.
   */
  async run<T>(
    signal: AbortSignal,
    fn: (client: ImapFlow) => Promise<T>,
    options: { idempotent?: boolean } = {},
  ): Promise<T> {
    return this.mutex.run(async () => {
      for (let attempt = 0; ; attempt++) {
        const opened = await this.ensure(signal);
        try {
          return await guarded(fn(opened.client), signal, this.timeouts.operationMs, () =>
            this.drop(opened),
          );
        } catch (err) {
          if (signal.aborted) {
            throw err;
          }
          const mapped = imapError(err);
          const lostConnection = !opened.client.usable;
          if (lostConnection) {
            this.drop(opened);
          }
          // A read that met a connection the server had already closed (idle timeout,
          // BYE) is retried once on a fresh connection. Writes are never retried here.
          if (
            options.idempotent &&
            lostConnection &&
            attempt === 0 &&
            mapped.category === 'transient'
          ) {
            continue;
          }
          throw mapped;
        }
      }
    });
  }

  /** `run` for read-only operations: retried once after a lost connection. */
  async read<T>(signal: AbortSignal, fn: (client: ImapFlow) => Promise<T>): Promise<T> {
    return this.run(signal, fn, { idempotent: true });
  }

  private drop(opened: OpenedImap): void {
    opened.client.close();
    if (this.current === opened) {
      this.current = null;
    }
  }

  async close(): Promise<void> {
    if (this.closed) {
      return;
    }
    this.closed = true;
    const current = this.current;
    this.current = null;
    if (current) {
      try {
        await Promise.race([
          current.client.logout(),
          new Promise((resolve) => setTimeout(resolve, 2_000).unref()),
        ]);
      } catch {
        // already gone
      }
      current.client.close();
    }
  }
}
