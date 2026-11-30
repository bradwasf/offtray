/**
 * Authenticated SMTP submission through nodemailer's SMTPConnection, with
 * the socket opened by this package to the pre-validated address. Classifies
 * the outcome precisely; never retries.
 */
import net from 'node:net';
import { Readable } from 'node:stream';
import tls, { type ConnectionOptions } from 'node:tls';
import SMTPConnection from 'nodemailer/lib/smtp-connection';
import { ProviderError, type ErrorCategory, type TlsInfo } from '@shm/contracts';
import type { ImapSmtpCredentials, Timeouts } from './config';
import { abortError, throwIfAborted } from './concurrency';
import type { ValidatedEndpoint } from './endpoint-policy';
import { smtpError, smtpReplyError } from './errors';
import { describeTlsSocket } from './tls-policy';

/** EHLO name: an address literal, so the local host name is never disclosed. */
const EHLO_NAME = '[127.0.0.1]';

export interface SmtpSession {
  connection: SMTPConnection;
  tlsInfo: TlsInfo | null;
}

export interface SmtpStepState {
  tcpConnected: boolean;
  tlsEstablished: boolean;
}

function openSocket(
  endpoint: ValidatedEndpoint,
  tlsOptions: ConnectionOptions,
  timeoutMs: number,
  signal: AbortSignal,
  state: SmtpStepState,
): Promise<net.Socket> {
  return new Promise((resolve, reject) => {
    let settled = false;
    const finish = (err: unknown, socket?: net.Socket): void => {
      if (settled) {
        return;
      }
      settled = true;
      clearTimeout(timer);
      signal.removeEventListener('abort', onAbort);
      if (err || !socket) {
        socketRef.destroy();
        reject(err instanceof Error ? err : new Error('connection failed'));
        return;
      }
      resolve(socket);
    };
    const onAbort = (): void => finish(abortError(signal));
    const timer = setTimeout(
      () =>
        finish(
          new ProviderError('transient', 'The mail server did not respond in time', {
            diagnostic: 'timeout:connect',
          }),
        ),
      timeoutMs,
    );
    signal.addEventListener('abort', onAbort, { once: true });
    let socketRef: net.Socket;
    if (endpoint.security === 'tls') {
      const socket = tls.connect(
        { ...tlsOptions, host: endpoint.address, port: endpoint.port },
        () => {
          state.tlsEstablished = true;
          finish(null, socket);
        },
      );
      socket.once('connect', () => {
        state.tcpConnected = true;
      });
      socketRef = socket;
    } else {
      const socket = net.connect({ host: endpoint.address, port: endpoint.port }, () => {
        state.tcpConnected = true;
        finish(null, socket);
      });
      socketRef = socket;
    }
    socketRef.once('error', (err) => finish(err));
  });
}

/** Opens a connection, completes TLS (implicit or mandatory STARTTLS) and EHLO. No AUTH yet. */
export async function openSmtp(
  endpoint: ValidatedEndpoint,
  tlsOptions: ConnectionOptions,
  timeouts: Timeouts,
  signal: AbortSignal,
  state: SmtpStepState = { tcpConnected: false, tlsEstablished: false },
): Promise<SmtpSession> {
  throwIfAborted(signal);
  let socket: net.Socket;
  try {
    socket = await openSocket(endpoint, tlsOptions, timeouts.connectMs, signal, state);
  } catch (err) {
    if (signal.aborted) {
      throw err;
    }
    throw smtpError(err);
  }
  const implicit = endpoint.security === 'tls';
  const connection = new SMTPConnection({
    connection: socket,
    secure: implicit,
    secured: implicit,
    requireTLS: !implicit,
    ignoreTLS: false,
    opportunisticTLS: false,
    host: endpoint.host,
    port: endpoint.port,
    ...(typeof tlsOptions.servername === 'string' ? { servername: tlsOptions.servername } : {}),
    tls: tlsOptions,
    name: EHLO_NAME,
    logger: false,
    debug: false,
    transactionLog: false,
    connectionTimeout: timeouts.connectMs,
    greetingTimeout: timeouts.greetingMs,
    socketTimeout: timeouts.socketMs,
  });
  connection.on('error', () => undefined);
  const onAbort = (): void => connection.close();
  signal.addEventListener('abort', onAbort, { once: true });
  try {
    await new Promise<void>((resolve, reject) => {
      // Handshake failures (TLS, STARTTLS refused, greeting) arrive as 'error' events.
      const onError = (err: Error): void => reject(err);
      const onEnd = (): void =>
        reject(
          new ProviderError('transient', 'The connection was closed', {
            diagnostic: 'smtp:closed',
          }),
        );
      connection.once('error', onError);
      connection.once('end', onEnd);
      connection.connect((err) => {
        connection.removeListener('error', onError);
        connection.removeListener('end', onEnd);
        if (err) {
          reject(err);
        } else {
          resolve();
        }
      });
    });
  } catch (err) {
    connection.close();
    if (signal.aborted) {
      throw abortError(signal);
    }
    throw smtpError(err);
  } finally {
    signal.removeEventListener('abort', onAbort);
  }
  const secureSocket = connection._socket;
  if (!connection.secure || !(secureSocket instanceof tls.TLSSocket)) {
    connection.close();
    throw new ProviderError('tls', 'A secure connection could not be established', {
      diagnostic: 'tls:not-secure',
    });
  }
  state.tlsEstablished = true;
  return { connection, tlsInfo: describeTlsSocket(secureSocket) };
}

export async function smtpLogin(
  session: SmtpSession,
  credentials: ImapSmtpCredentials,
  signal: AbortSignal,
): Promise<void> {
  const onAbort = (): void => session.connection.close();
  signal.addEventListener('abort', onAbort, { once: true });
  try {
    await new Promise<void>((resolve, reject) => {
      session.connection.login({ user: credentials.username, pass: credentials.password }, (err) =>
        err ? reject(err) : resolve(),
      );
    });
  } catch (err) {
    session.connection.close();
    if (signal.aborted) {
      throw abortError(signal);
    }
    throw smtpError(err);
  } finally {
    signal.removeEventListener('abort', onAbort);
  }
}

export type SubmitResult =
  | { status: 'accepted'; rejectedRecipients: number }
  | { status: 'rejected'; category: ErrorCategory; error: ProviderError }
  | { status: 'unknown'; error: ProviderError };

interface SmtpSendError {
  responseCode?: unknown;
  code?: unknown;
}

/**
 * Submits one message. The outcome is `unknown` whenever the connection fails
 * after the message data was handed over completely but before the server's
 * final reply: the server may have accepted it.
 */
export async function submit(
  session: SmtpSession,
  envelope: { from: string; to: string[] },
  raw: Uint8Array,
  signal: AbortSignal,
): Promise<SubmitResult> {
  let dataHandedOver = false;
  const body = Readable.from([Buffer.from(raw.buffer, raw.byteOffset, raw.byteLength)], {
    objectMode: false,
  });
  body.once('end', () => {
    dataHandedOver = true;
  });
  const onAbort = (): void => session.connection.close();
  signal.addEventListener('abort', onAbort, { once: true });
  try {
    const info = await new Promise<{ rejected?: unknown[] }>((resolve, reject) => {
      session.connection.send({ from: envelope.from, to: envelope.to }, body, (err, result) =>
        err ? reject(err) : resolve(result ?? {}),
      );
    });
    return {
      status: 'accepted',
      rejectedRecipients: Array.isArray(info.rejected) ? info.rejected.length : 0,
    };
  } catch (err) {
    const shape = (err ?? {}) as SmtpSendError;
    const responseCode = typeof shape.responseCode === 'number' ? shape.responseCode : null;
    if (responseCode !== null) {
      // The server answered definitively (envelope, DATA command or final reply).
      const error = smtpReplyError(responseCode, err);
      return { status: 'rejected', category: error.category, error };
    }
    if (dataHandedOver) {
      return {
        status: 'unknown',
        error: new ProviderError(
          'ambiguous',
          'The connection was lost after the message was transmitted',
          {
            diagnostic: `smtp:after-data:${typeof shape.code === 'string' ? shape.code : 'error'}`,
          },
        ),
      };
    }
    if (signal.aborted) {
      throw abortError(signal);
    }
    const error = smtpError(err);
    return { status: 'rejected', category: error.category, error };
  } finally {
    signal.removeEventListener('abort', onAbort);
  }
}

export function closeSmtp(session: SmtpSession): void {
  try {
    session.connection.quit();
  } catch {
    // ignore
  }
  setTimeout(() => session.connection.close(), 1_000).unref();
}
