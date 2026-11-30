/**
 * Push via IMAP IDLE on a dedicated INBOX connection (EXAMINE, so it can
 * never change state). imapflow re-issues IDLE every `keepaliveMs` (below the
 * 29 minute limit of RFC 2177). A dropped connection is re-established with
 * exponential backoff; the wait then resolves because changes may have been
 * missed while disconnected.
 */
import { ProviderError } from '@shm/contracts';
import { abortError, sleep, throwIfAborted } from './concurrency';
import type { OpenedImap } from './imap-client';

type IdleEvent = 'change' | 'closed';

export class IdleWatcher {
  private opened: OpenedImap | null = null;
  private pending = false;
  private everConnected = false;
  private listeners = new Set<(event: IdleEvent) => void>();
  private stopped = false;

  constructor(
    private readonly open: (signal: AbortSignal) => Promise<OpenedImap>,
    private readonly backoff: { initial: number; max: number },
  ) {}

  private emit(event: IdleEvent): void {
    if (event === 'change') {
      this.pending = true;
    }
    for (const listener of [...this.listeners]) {
      listener(event);
    }
  }

  private async connectOnce(signal: AbortSignal): Promise<void> {
    const opened = await this.open(signal);
    const { client } = opened;
    if (!client.capabilities.has('IDLE')) {
      client.close();
      throw new ProviderError('unsupported', 'The server does not support IDLE; poll instead', {
        diagnostic: 'imap:no-idle',
      });
    }
    try {
      await client.mailboxOpen('INBOX', { readOnly: true });
    } catch (err) {
      client.close();
      throw err;
    }
    const onChange = (): void => this.emit('change');
    client.on('exists', onChange);
    client.on('expunge', onChange);
    client.on('flags', onChange);
    client.on('close', () => {
      if (this.opened === opened) {
        this.opened = null;
      }
      this.emit('closed');
    });
    this.opened = opened;
    // Runs until the connection closes; imapflow restarts IDLE every maxIdleTime.
    client.idle().catch(() => undefined);
  }

  private async connectWithBackoff(signal: AbortSignal): Promise<void> {
    let delay = this.backoff.initial;
    for (;;) {
      throwIfAborted(signal);
      try {
        await this.connectOnce(signal);
        return;
      } catch (err) {
        if (signal.aborted) {
          throw abortError(signal);
        }
        const category = err instanceof ProviderError ? err.category : 'transient';
        // Only transient failures are retried here; auth, TLS and policy errors surface.
        if (category !== 'transient' && category !== 'rate_limited') {
          throw err;
        }
        const retryAfter = err instanceof ProviderError && err.retryAfterMs ? err.retryAfterMs : 0;
        await sleep(Math.max(delay, retryAfter) * (0.75 + Math.random() * 0.5), signal);
        delay = Math.min(this.backoff.max, delay * 2);
      }
    }
  }

  private next(signal: AbortSignal): Promise<IdleEvent> {
    return new Promise((resolve, reject) => {
      const listener = (event: IdleEvent): void => {
        cleanup();
        resolve(event);
      };
      const onAbort = (): void => {
        cleanup();
        reject(abortError(signal));
      };
      const cleanup = (): void => {
        this.listeners.delete(listener);
        signal.removeEventListener('abort', onAbort);
      };
      this.listeners.add(listener);
      signal.addEventListener('abort', onAbort, { once: true });
    });
  }

  async wait(signal: AbortSignal): Promise<void> {
    throwIfAborted(signal);
    this.stopped = false;
    for (;;) {
      if (!this.opened) {
        const reconnect = this.everConnected;
        await this.connectWithBackoff(signal);
        this.everConnected = true;
        if (reconnect) {
          this.pending = false;
          return;
        }
      }
      if (this.pending) {
        this.pending = false;
        return;
      }
      const event = await this.next(signal);
      if (this.stopped) {
        throw new ProviderError('transient', 'The connection was closed', {
          diagnostic: 'idle:stopped',
        });
      }
      if (event === 'change') {
        this.pending = false;
        return;
      }
    }
  }

  close(): void {
    this.stopped = true;
    const opened = this.opened;
    this.opened = null;
    this.everConnected = false;
    opened?.client.close();
  }
}
