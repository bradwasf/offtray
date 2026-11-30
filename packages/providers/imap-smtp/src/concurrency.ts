/** Small helpers: a FIFO mutex and abort/timeout racing. */
import { ProviderError } from '@shm/contracts';

export class Mutex {
  private tail: Promise<void> = Promise.resolve();

  async run<T>(fn: () => Promise<T>): Promise<T> {
    let release: () => void = () => undefined;
    const previous = this.tail;
    this.tail = new Promise<void>((resolve) => {
      release = resolve;
    });
    await previous;
    try {
      return await fn();
    } finally {
      release();
    }
  }
}

export function abortError(signal: AbortSignal): Error {
  const reason: unknown = signal.reason;
  return reason instanceof Error
    ? reason
    : new DOMException('The operation was aborted', 'AbortError');
}

export function throwIfAborted(signal: AbortSignal): void {
  if (signal.aborted) {
    throw abortError(signal);
  }
}

/**
 * Races `work` against the abort signal and a timeout. On either, `onCancel`
 * runs (it must release the connection) and the promise rejects with the abort
 * reason or a transient timeout error. A late rejection of `work` is swallowed.
 */
export async function guarded<T>(
  work: Promise<T>,
  signal: AbortSignal,
  timeoutMs: number,
  onCancel: () => void,
): Promise<T> {
  throwIfAborted(signal);
  let timer: NodeJS.Timeout | undefined;
  let onAbort: (() => void) | undefined;
  const cancelled = new Promise<never>((_resolve, reject) => {
    onAbort = () => {
      onCancel();
      reject(abortError(signal));
    };
    signal.addEventListener('abort', onAbort, { once: true });
    timer = setTimeout(() => {
      onCancel();
      reject(
        new ProviderError('transient', 'The mail server did not respond in time', {
          diagnostic: 'timeout',
        }),
      );
    }, timeoutMs);
  });
  work.catch(() => undefined);
  try {
    return await Promise.race([work, cancelled]);
  } finally {
    clearTimeout(timer);
    if (onAbort) {
      signal.removeEventListener('abort', onAbort);
    }
  }
}

export function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(abortError(signal));
      return;
    }
    const timer = setTimeout(() => {
      signal.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    const onAbort = (): void => {
      clearTimeout(timer);
      reject(abortError(signal));
    };
    signal.addEventListener('abort', onAbort, { once: true });
  });
}
