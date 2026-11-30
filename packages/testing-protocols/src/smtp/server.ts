/**
 * SMTP sink for tests, built on the `smtp-server` package. Records envelopes
 * and raw message data, requires AUTH, and injects faults at each stage of
 * the transaction, including the ambiguous "DATA accepted, then the
 * connection dropped before the final reply" case.
 */
import type { SecureVersion } from 'node:tls';
import { SMTPServer, type SMTPServerSession } from 'smtp-server';

interface SmtpTlsConstraints {
  minVersion?: SecureVersion;
  maxVersion?: SecureVersion;
  ecdhCurve?: string;
}

export type FakeSmtpTlsConfig =
  | ({ mode: 'implicit'; key: string; cert: string } & SmtpTlsConstraints)
  | ({ mode: 'starttls'; key: string; cert: string } & SmtpTlsConstraints)
  /** No TLS at all and STARTTLS hidden. Only for negative tests. */
  | { mode: 'plaintext' };

export interface FakeSmtpServerOptions {
  tls: FakeSmtpTlsConfig;
  users?: Array<{ username: string; password: string }>;
}

export interface ReceivedMessage {
  mailFrom: string;
  rcptTo: string[];
  raw: Buffer;
  user: string | null;
  secure: boolean;
  /** False when the server dropped the connection instead of sending the final reply. */
  finalReplySent: boolean;
}

/** An SMTP reply the sink should give instead of accepting. */
export interface SmtpReply {
  code: number;
  message?: string;
}

export interface SmtpFaults {
  /** Reject MAIL FROM with this reply. */
  mailFrom?: SmtpReply;
  /** Reject RCPT TO for matching recipients (all when `match` is absent). */
  rcptTo?: SmtpReply & { match?: (address: string) => boolean };
  /** Reject the message after the data was received. */
  data?: SmtpReply;
  /** Receive the full message, then cut the connection before the final reply. */
  dropAfterData?: boolean;
  /** Cut the connection while the message data is being received. */
  dropDuringData?: boolean;
  /** Delay every MAIL/RCPT/DATA reply by this many milliseconds. */
  delayMs?: number;
  /** Delay only the final reply after the message data. */
  dataReplyDelayMs?: number;
}

function replyError(reply: SmtpReply, fallback: string): Error & { responseCode: number } {
  const err = new Error(reply.message ?? fallback) as Error & { responseCode: number };
  err.responseCode = reply.code;
  return err;
}

function delay(ms: number | undefined): Promise<void> {
  return ms ? new Promise((resolve) => setTimeout(resolve, ms)) : Promise.resolve();
}

export class FakeSmtpServer {
  readonly messages: ReceivedMessage[] = [];
  /** AUTH attempts; passwords are never recorded. */
  readonly authLog: Array<{ method: string; username: string; success: boolean; secure: boolean }> =
    [];
  faults: SmtpFaults = {};
  connectionCount = 0;

  private readonly users: Map<string, string>;
  private readonly server: SMTPServer;
  private listenPort = 0;

  constructor(private readonly options: FakeSmtpServerOptions) {
    this.users = new Map(
      (options.users ?? [{ username: 'user@example.test', password: 'app-password-1' }]).map(
        (u) => [u.username, u.password],
      ),
    );
    const tlsConfig = options.tls;
    this.server = new SMTPServer({
      secure: tlsConfig.mode === 'implicit',
      ...(tlsConfig.mode === 'plaintext'
        ? {}
        : {
            key: tlsConfig.key,
            cert: tlsConfig.cert,
            ...(tlsConfig.minVersion ? { minVersion: tlsConfig.minVersion } : {}),
            ...(tlsConfig.maxVersion ? { maxVersion: tlsConfig.maxVersion } : {}),
            ...(tlsConfig.ecdhCurve ? { ecdhCurve: tlsConfig.ecdhCurve } : {}),
          }),
      hideSTARTTLS: tlsConfig.mode !== 'starttls',
      disabledCommands: tlsConfig.mode === 'plaintext' ? ['STARTTLS'] : [],
      // A plaintext sink accepts AUTH in the clear so a test can prove the client never sends it.
      allowInsecureAuth: tlsConfig.mode === 'plaintext',
      authMethods: ['PLAIN', 'LOGIN'],
      authOptional: false,
      disableReverseLookup: true,
      logger: false,
      name: 'smtp.example.test',
      banner: 'fake submission service',
      size: 25 * 1024 * 1024,
      onConnect: (_session, callback) => {
        this.connectionCount += 1;
        callback();
      },
      onAuth: (auth, session, callback) => {
        const username = auth.username ?? '';
        const expected = this.users.get(username);
        const success = expected !== undefined && auth.password === expected;
        this.authLog.push({ method: auth.method, username, success, secure: session.secure });
        if (!success) {
          callback(
            replyError({ code: 535, message: 'Authentication credentials invalid' }, 'auth failed'),
          );
          return;
        }
        callback(null, { user: username });
      },
      onMailFrom: (_address, _session, callback) => {
        void delay(this.faults.delayMs).then(() => {
          const fault = this.faults.mailFrom;
          callback(fault ? replyError(fault, 'Sender rejected') : null);
        });
      },
      onRcptTo: (address, _session, callback) => {
        void delay(this.faults.delayMs).then(() => {
          const fault = this.faults.rcptTo;
          if (fault && (!fault.match || fault.match(address.address))) {
            callback(replyError(fault, 'Recipient rejected'));
            return;
          }
          callback(null);
        });
      },
      onData: (stream, session, callback) => {
        const chunks: Buffer[] = [];
        let dropped = false;
        stream.on('data', (chunk: Buffer) => {
          chunks.push(chunk);
          if (this.faults.dropDuringData && !dropped) {
            dropped = true;
            this.dropSession(session);
          }
        });
        stream.on('end', () => {
          if (dropped) {
            return;
          }
          const raw = Buffer.concat(chunks);
          const record: ReceivedMessage = {
            mailFrom: session.envelope.mailFrom ? session.envelope.mailFrom.address : '',
            rcptTo: session.envelope.rcptTo.map((r) => r.address),
            raw,
            user: typeof session.user === 'string' ? session.user : null,
            secure: session.secure,
            finalReplySent: !this.faults.dropAfterData,
          };
          void delay((this.faults.delayMs ?? 0) + (this.faults.dataReplyDelayMs ?? 0)).then(() => {
            if (this.faults.dropAfterData) {
              this.messages.push(record);
              this.dropSession(session);
              return;
            }
            if (this.faults.data) {
              callback(replyError(this.faults.data, 'Message rejected'));
              return;
            }
            this.messages.push(record);
            callback(null, 'Message queued as fake-1');
          });
        });
      },
    });
    this.server.on('error', () => undefined);
  }

  private dropSession(session: SMTPServerSession): void {
    for (const connection of this.server.connections) {
      if (connection.id === session.id) {
        connection._socket.destroy();
      }
    }
  }

  async listen(): Promise<{ host: string; port: number }> {
    await new Promise<void>((resolve, reject) => {
      this.server.server.once('error', reject);
      this.server.listen(0, '127.0.0.1', () => {
        this.server.server.removeListener('error', reject);
        resolve();
      });
    });
    const address = this.server.server.address();
    if (!address || typeof address === 'string') {
      throw new Error('fake SMTP server: no address');
    }
    this.listenPort = address.port;
    return { host: '127.0.0.1', port: address.port };
  }

  get port(): number {
    return this.listenPort;
  }

  get tlsMode(): FakeSmtpTlsConfig['mode'] {
    return this.options.tls.mode;
  }

  /** Cuts every open connection abruptly. */
  dropConnections(): void {
    for (const connection of this.server.connections) {
      connection._socket.destroy();
    }
  }

  async close(): Promise<void> {
    this.dropConnections();
    await new Promise<void>((resolve) => this.server.close(() => resolve()));
  }
}

export async function startFakeSmtpServer(options: FakeSmtpServerOptions): Promise<FakeSmtpServer> {
  const server = new FakeSmtpServer(options);
  await server.listen();
  return server;
}
