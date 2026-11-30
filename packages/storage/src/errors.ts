/** Base class of every error thrown deliberately by `@shm/storage`. Messages never contain mail content. */
export class StorageError extends Error {
  readonly code: string;
  constructor(code: string, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = 'StorageError';
    this.code = code;
  }
}

/** The database key does not decrypt the file (or the file is not a database at all). */
export class WrongKeyError extends StorageError {
  constructor(file: 'main' | 'blobs', options?: { cause?: unknown }) {
    super(
      'database_key_rejected',
      `the ${file} database could not be decrypted with this key`,
      options,
    );
    this.name = 'WrongKeyError';
  }
}

/** An existing database file is plaintext SQLite. It is never opened. */
export class PlaintextDatabaseError extends StorageError {
  constructor(file: 'main' | 'blobs') {
    super('plaintext_database', `refusing to open a plaintext ${file} database`);
    this.name = 'PlaintextDatabaseError';
  }
}

/** Post-open verification found that encryption is not actually in effect. */
export class EncryptionNotActiveError extends StorageError {
  constructor(detail: string) {
    super('encryption_not_active', `database encryption verification failed: ${detail}`);
    this.name = 'EncryptionNotActiveError';
  }
}

export class SchemaTooNewError extends StorageError {
  readonly found: number;
  readonly supported: number;
  constructor(found: number, supported: number) {
    super(
      'schema_too_new',
      `database schema version ${found} is newer than this build supports (${supported})`,
    );
    this.name = 'SchemaTooNewError';
    this.found = found;
    this.supported = supported;
  }
}

export class MigrationError extends StorageError {
  constructor(version: number, options?: { cause?: unknown }) {
    super('migration_failed', `migration ${version} failed and was rolled back`, options);
    this.name = 'MigrationError';
  }
}

/** The entity does not exist, or exists in a different account than the scope asked for. */
export class NotFoundError extends StorageError {
  constructor(entity: string) {
    super('not_found', `${entity} not found`);
    this.name = 'NotFoundError';
  }
}

/** Input violates a storage invariant (cross-account link, bad state transition, malformed value). */
export class StorageValidationError extends StorageError {
  constructor(message: string) {
    super('validation_failed', message);
    this.name = 'StorageValidationError';
  }
}

export class InvalidCursorError extends StorageError {
  constructor() {
    super('invalid_cursor', 'invalid pagination cursor');
    this.name = 'InvalidCursorError';
  }
}

/** The same operation id was reused with a different request fingerprint. */
export class IdempotencyConflictError extends StorageError {
  constructor() {
    super('idempotency_conflict', 'operation id was already used for a different request');
    this.name = 'IdempotencyConflictError';
  }
}

export class BlobIntegrityError extends StorageError {
  constructor() {
    super('blob_integrity', 'blob content failed its integrity check');
    this.name = 'BlobIntegrityError';
  }
}
