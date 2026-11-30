import { createHash, timingSafeEqual } from 'node:crypto';

export type BootstrapResult = 'ok' | 'invalid' | 'locked' | 'consumed';

export interface BootstrapSecretOptions {
  /** Failed attempts allowed before the verifier locks permanently. Default 5. */
  maxFailures?: number;
}

/**
 * Verifier for the per-launch desktop bootstrap secret.
 *
 * - Holds only a SHA-384 digest of the secret, never the secret itself.
 * - Constant-time comparison (digest vs digest, equal lengths).
 * - Single use: after one successful exchange every later attempt, including
 *   a replay of the correct secret, returns `consumed`.
 * - Locks permanently after `maxFailures` wrong guesses (the shell restarts the
 *   server with a new secret if that ever happens).
 */
export class BootstrapSecret {
  #digest: Buffer | null;
  #failures = 0;
  #consumed = false;
  readonly #maxFailures: number;

  constructor(secret: string, options: BootstrapSecretOptions = {}) {
    if (typeof secret !== 'string' || secret.length < 43) {
      throw new RangeError('BootstrapSecret: secret must be at least 43 characters (256 bits)');
    }
    this.#digest = digest(secret);
    this.#maxFailures = options.maxFailures ?? 5;
    if (!Number.isInteger(this.#maxFailures) || this.#maxFailures < 1) {
      throw new RangeError('BootstrapSecret: maxFailures must be a positive integer');
    }
  }

  get state(): 'armed' | 'consumed' | 'locked' {
    if (this.#consumed) return 'consumed';
    if (this.#failures >= this.#maxFailures) return 'locked';
    return 'armed';
  }

  get failures(): number {
    return this.#failures;
  }

  verify(candidate: unknown): BootstrapResult {
    if (this.#consumed) return 'consumed';
    if (this.#failures >= this.#maxFailures || this.#digest === null) return 'locked';
    const presented = typeof candidate === 'string' && candidate.length <= 1024 ? candidate : '';
    const match = timingSafeEqual(digest(presented), this.#digest);
    if (match) {
      this.#consumed = true;
      this.#digest.fill(0);
      this.#digest = null;
      return 'ok';
    }
    this.#failures++;
    if (this.#failures >= this.#maxFailures) {
      this.#digest.fill(0);
      this.#digest = null;
      return 'locked';
    }
    return 'invalid';
  }
}

function digest(value: string): Buffer {
  return createHash('sha384').update('shm-bootstrap-v1\0').update(value, 'utf8').digest();
}
