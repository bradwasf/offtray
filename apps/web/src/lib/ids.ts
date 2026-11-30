import { OperationId } from '@offtray/contracts';

function randomId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function')
    return crypto.randomUUID();
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');
}

/** Client-generated idempotency key for a mutation or a send. */
export function newOperationId(): OperationId {
  return OperationId.parse(`op_${randomId()}`);
}
