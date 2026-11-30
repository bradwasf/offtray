import { monotonicFactory } from 'ulid';
import type { EmailAddress } from '@shm/contracts';

const nextUlid = monotonicFactory();

/** New ULID, cast to the requested branded id type. ULIDs satisfy the contracts' opaque-id pattern. */
export function newId<T extends string>(): T {
  return nextUlid() as T;
}

/** Opaque blob identifier. */
export type BlobId = string & { readonly __brand: 'BlobId' };

export const toInt = (b: boolean): number => (b ? 1 : 0);
export const toBool = (n: unknown): boolean => n === 1 || n === 1n;
export const nullableBool = (b: boolean | null | undefined): number | null =>
  b === null || b === undefined ? null : toInt(b);

export function toIso(ms: number): string {
  return new Date(ms).toISOString();
}

export function fromIso(iso: string): number {
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) throw new RangeError('invalid instant');
  return ms;
}

export function parseJson<T>(text: string | null | undefined, fallback: T): T {
  if (text === null || text === undefined) return fallback;
  try {
    return JSON.parse(text) as T;
  } catch {
    return fallback;
  }
}

export function addresses(text: string | null | undefined): EmailAddress[] {
  const v = parseJson<unknown>(text, []);
  return Array.isArray(v) ? (v as EmailAddress[]) : [];
}

export function addressText(list: readonly EmailAddress[]): string {
  return list.map((a) => (a.name ? `${a.name} ${a.address}` : a.address)).join(' ');
}
