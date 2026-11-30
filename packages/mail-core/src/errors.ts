/**
 * Typed errors raised by `@shm/mail-core`. Messages are safe to log: they never
 * contain message content, addresses, subjects or filenames.
 */

export type MailParseErrorCode =
  | 'too_large'
  | 'nesting_too_deep'
  | 'too_many_parts'
  | 'headers_too_large'
  | 'too_many_addresses'
  | 'time_budget_exceeded'
  | 'invalid_input'
  | 'malformed';

export class MailParseError extends Error {
  readonly code: MailParseErrorCode;

  constructor(code: MailParseErrorCode, safeMessage: string, options?: { cause?: unknown }) {
    super(safeMessage, options?.cause === undefined ? undefined : { cause: options.cause });
    this.name = 'MailParseError';
    this.code = code;
  }
}

export type ComposeErrorCode =
  | 'header_injection'
  | 'invalid_address'
  | 'invalid_identity'
  | 'invalid_message_id'
  | 'invalid_date'
  | 'invalid_attachment'
  | 'no_recipients'
  | 'too_many_recipients'
  | 'too_large'
  | 'build_failed';

export class ComposeError extends Error {
  readonly code: ComposeErrorCode;
  /** Which input field was rejected (e.g. `subject`, `to[3]`). Never the value itself. */
  readonly field: string | undefined;

  constructor(
    code: ComposeErrorCode,
    safeMessage: string,
    options: { field?: string; cause?: unknown } = {},
  ) {
    super(safeMessage, options.cause === undefined ? undefined : { cause: options.cause });
    this.name = 'ComposeError';
    this.code = code;
    this.field = options.field;
  }
}

export class InvalidTimeZoneError extends Error {
  constructor() {
    super('Unknown or unsupported IANA timezone');
    this.name = 'InvalidTimeZoneError';
  }
}
