/**
 * Opaque sync cursors. The engine must not parse them; the adapter validates
 * them like any external input and reports `invalid_cursor` for anything it
 * cannot honour.
 */
import { ProviderError } from '@shm/contracts';
import { z } from 'zod';

const InitialCursor = z.object({
  v: z.literal(1),
  /** Server cursor epoch; expired when the server bumps it. */
  e: z.number().int().positive(),
  p: z.literal('i'),
  /** Baseline: log sequence at the start of the initial sync. */
  b: z.number().int().nonnegative(),
  /** Last row emitted. */
  r: z.number().int().min(-1),
  /** Messages emitted so far (progress). */
  d: z.number().int().nonnegative(),
  /** Highest mailbox ordinal announced. */
  mk: z.number().int().nonnegative(),
  sn: z.number().nullable(),
});

const HistoryCursor = z.object({
  v: z.literal(1),
  e: z.number().int().positive(),
  p: z.literal('h'),
  /** Last log sequence delivered. */
  s: z.number().int().nonnegative(),
  sn: z.number().nullable(),
});

export const CursorState = z.discriminatedUnion('p', [InitialCursor, HistoryCursor]);
export type CursorState = z.infer<typeof CursorState>;
export type InitialCursorState = z.infer<typeof InitialCursor>;
export type HistoryCursorState = z.infer<typeof HistoryCursor>;

const PREFIX = 'mock1.';

export function encodeCursor(state: CursorState): string {
  return PREFIX + Buffer.from(JSON.stringify(state), 'utf8').toString('base64url');
}

export function decodeCursor(cursor: string): CursorState {
  const invalid = () =>
    new ProviderError('invalid_cursor', 'Sync cursor is not valid for this account');
  if (!cursor.startsWith(PREFIX) || cursor.length > 1024) throw invalid();
  let json: unknown;
  try {
    json = JSON.parse(Buffer.from(cursor.slice(PREFIX.length), 'base64url').toString('utf8'));
  } catch {
    throw invalid();
  }
  const parsed = CursorState.safeParse(json);
  if (!parsed.success) throw invalid();
  return parsed.data;
}
