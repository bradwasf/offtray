import { z } from 'zod';

/** Stable machine-readable API error codes. Messages are safe to display and never contain mail content. */
export const ApiErrorCode = z.enum([
  'unauthenticated',
  'forbidden',
  'not_found',
  'validation_failed',
  'conflict',
  'precondition_failed',
  'rate_limited',
  'origin_rejected',
  'csrf_failed',
  'payload_too_large',
  'unsupported',
  'provider_error',
  'unavailable',
  'internal',
]);
export type ApiErrorCode = z.infer<typeof ApiErrorCode>;

export const ApiError = z.object({
  error: z.object({
    code: ApiErrorCode,
    message: z.string(),
    requestId: z.string(),
    /** Field-level validation issues or other structured, non-sensitive detail. */
    details: z.array(z.object({ path: z.string(), message: z.string() })).optional(),
    retryAfterSeconds: z.number().int().nonnegative().optional(),
  }),
});
export type ApiError = z.infer<typeof ApiError>;

/**
 * Retry classification shared by provider adapters and the sync/mutation engine.
 *
 * - auth: credentials expired or revoked; stop and ask the owner to reauthorize.
 * - transient: network or server hiccup; retry with jittered exponential backoff.
 * - rate_limited: provider quota; honour retryAfterMs.
 * - invalid_cursor: incremental state is stale; run a safe full reconciliation.
 * - conflict / not_found: the provider state moved; reconcile, do not blindly retry.
 * - unsupported: the provider lacks the capability; never substitute a destructive fallback.
 * - tls: certificate or negotiation failure; never downgrade or retry in plaintext.
 * - ambiguous: the provider may or may not have applied the operation (e.g. SMTP timeout after DATA).
 * - permanent: will not succeed on retry.
 */
export const ErrorCategory = z.enum([
  'auth',
  'transient',
  'rate_limited',
  'invalid_cursor',
  'conflict',
  'not_found',
  'unsupported',
  'tls',
  'ambiguous',
  'permanent',
]);
export type ErrorCategory = z.infer<typeof ErrorCategory>;
