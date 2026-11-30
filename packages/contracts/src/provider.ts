/**
 * The provider adapter contract.
 *
 * An adapter translates one mail system (Gmail API, IMAP+SMTP, Microsoft Graph,
 * the synthetic mock) into the operations below. The sync and mutation engine
 * in `@offtray/mail-core` is the only caller. Adapters never touch the database,
 * the HTTP API or the UI, and adding a provider must not require UI changes.
 *
 * Rules every adapter must follow:
 * - All keys are provider identifiers scoped to ONE account. Never reuse state across accounts.
 * - Report what the provider actually did. Never substitute a destructive
 *   operation for a missing capability (no delete in place of archive).
 * - Fetching must not change provider state (use non-mutating fetches; never mark read).
 * - Throw `ProviderError` with an accurate category; the engine decides on retries.
 * - Honour the AbortSignal promptly and release connections. An aborted call
 *   rejects with the signal's own reason (an AbortError), not a ProviderError.
 * - A call made before `connect()` throws ProviderError('transient').
 * - Message-ID values (`headers.messageId`, `inReplyTo`, `references`) keep
 *   their angle brackets exactly as they appear in the header.
 * - `mailbox_remove` for a label implies that label is dropped from every message.
 * - `remove_mailbox` on a folders provider is 'unsupported': removing a folder
 *   copy would be an expunge.
 * - Labels providers have no archive mailbox: archived means "no inbox label".
 * - Never log message content, addresses, filenames or credentials.
 */
import type { AccountTestResult, CreateAccountRequest, ImapSmtpSettings } from './api';
import type { ProviderCapabilities, ProviderKind, ProviderPreset, TlsInfo } from './capabilities';
import type { EmailAddress, MailboxRole } from './domain';
import type { ErrorCategory } from './errors';

export class ProviderError extends Error {
  readonly category: ErrorCategory;
  /** Provider-requested delay before retrying, when known. */
  readonly retryAfterMs: number | undefined;
  /** Short redacted diagnostic (status code, protocol response code). Never content. */
  readonly diagnostic: string | undefined;

  constructor(
    category: ErrorCategory,
    safeMessage: string,
    options: { retryAfterMs?: number; diagnostic?: string; cause?: unknown } = {},
  ) {
    super(safeMessage, options.cause === undefined ? undefined : { cause: options.cause });
    this.name = 'ProviderError';
    this.category = category;
    this.retryAfterMs = options.retryAfterMs;
    this.diagnostic = options.diagnostic;
  }
}

/* -------------------------------------------------------------- descriptors */

export interface ProviderMailbox {
  /** Stable account-scoped key: Gmail label id, or IMAP path plus UIDVALIDITY-independent identity chosen by the adapter. */
  key: string;
  kind: 'folder' | 'label';
  role: MailboxRole | null;
  name: string;
  /** Hierarchy segments, root first, decoded for display. */
  path: string[];
  parentKey: string | null;
  selectable: boolean;
}

export interface ProviderIdentity {
  key: string;
  name: string;
  address: string;
  isDefault: boolean;
  /** True only if the provider confirms mail may be sent with this From address. */
  providerConfirmed: boolean;
}

export interface ProviderMessageFlags {
  seen: boolean;
  flagged: boolean;
  answered: boolean;
  draft: boolean;
}

/**
 * Message metadata as reported by the provider. For `folders` providers each
 * copy of a message in a folder is its own ProviderMessage with exactly one
 * mailbox key (identity = folder + UIDVALIDITY + UID). For `labels` providers
 * one message carries every label it has.
 */
export interface ProviderMessage {
  /** Stable account-scoped key of this message (or this folder copy). */
  key: string;
  /** Provider-native thread key, when `capabilities.nativeThreads`. */
  threadKey: string | null;
  mailboxKeys: string[];
  flags: ProviderMessageFlags;
  /** Provider receive time (INTERNALDATE), epoch milliseconds. */
  receivedAt: number;
  sizeBytes: number;
  /** RFC 5322 header values. All untrusted. May be absent, duplicated or malformed. */
  headers: {
    messageId: string | null;
    inReplyTo: string | null;
    references: string[];
    subject: string;
    /** Date header as epoch milliseconds, when parseable. */
    date: number | null;
    from: EmailAddress[];
    to: EmailAddress[];
    cc: EmailAddress[];
    bcc: EmailAddress[];
    replyTo: EmailAddress[];
  };
  /** Provider-supplied preview text, if any. The engine derives its own from the body otherwise. */
  snippet: string | null;
  /** Hint from provider structure metadata; the parsed body is authoritative. */
  hasAttachments: boolean | null;
}

/* --------------------------------------------------------------------- sync */

export type SyncChange =
  | { type: 'mailbox_upsert'; mailbox: ProviderMailbox }
  | { type: 'mailbox_remove'; mailboxKey: string }
  /** Full current metadata of a message: create it or replace flags and mailbox membership. */
  | { type: 'message_upsert'; message: ProviderMessage }
  /** Flags changed; membership untouched. */
  | { type: 'message_flags'; key: string; flags: ProviderMessageFlags }
  /** Label membership delta (labels providers). */
  | { type: 'message_mailboxes'; key: string; add: string[]; remove: string[] }
  /** The message (or this folder copy) no longer exists at the provider. */
  | { type: 'message_remove'; key: string }
  /**
   * A folder's identity was reset (IMAP UIDVALIDITY change). Every message key
   * previously reported for this mailbox is invalid. The engine drops those
   * locations, keeps app-local data (drafts, pins, snoozes, pending mutations),
   * and the adapter follows with fresh upserts.
   */
  | { type: 'mailbox_reset'; mailboxKey: string };

export interface SyncBatch {
  changes: SyncChange[];
  /**
   * Opaque adapter state to persist ATOMICALLY with this batch's changes.
   * Passing it back resumes after this batch, including mid initial sync.
   */
  cursor: string;
  /** Initial-sync progress, when the adapter can estimate it. */
  progress: { done: number; total: number | null } | null;
}

export interface SyncRequest {
  /** Null for the first sync. Otherwise the cursor from the last committed batch. */
  cursor: string | null;
  /** Initial sync fetches messages newer than this (epoch ms). Null means everything. */
  since: number | null;
  /** Upper bound of changes per batch; adapters may yield fewer. */
  batchSize: number;
}

/* ---------------------------------------------------------------- mutations */

export type ProviderMutation =
  | {
      type: 'set_flags';
      keys: string[];
      add: Array<'seen' | 'flagged'>;
      remove: Array<'seen' | 'flagged'>;
    }
  /** Leave the inbox, keep the mail (Gmail: remove INBOX; IMAP: move to the archive folder). */
  | { type: 'archive'; keys: string[] }
  /** Return to the inbox from archive, trash or junk. */
  | { type: 'restore_to_inbox'; keys: string[] }
  | { type: 'trash'; keys: string[] }
  | { type: 'spam'; keys: string[] }
  | { type: 'move'; keys: string[]; toMailboxKey: string }
  | { type: 'add_mailbox'; keys: string[]; mailboxKey: string }
  | { type: 'remove_mailbox'; keys: string[]; mailboxKey: string };

export interface MutationItemOutcome {
  key: string;
  /**
   * applied: the provider performed it. noop: already in the requested state.
   * not_found: the message is gone; the engine reconciles. failed: see `error`.
   */
  status: 'applied' | 'noop' | 'not_found' | 'failed';
  /** New key when the operation re-keyed the message (IMAP MOVE/COPY to another folder). */
  newKey?: string;
  /** Mailbox the message now lives in, when it moved. */
  newMailboxKey?: string;
  error?: { category: ErrorCategory; message: string };
}

export interface MutationOutcome {
  items: MutationItemOutcome[];
}

/* ------------------------------------------------------------ drafts & send */

export interface SaveDraftRequest {
  /** Complete RFC 5322 message built by the engine. */
  raw: Uint8Array;
  /** Key of the provider draft being replaced, if any. */
  replaceKey: string | null;
}

export interface SendRequest {
  /** Complete RFC 5322 message built by the engine. Bcc header already removed. */
  raw: Uint8Array;
  envelope: { from: string; to: string[] };
  /** Identity key the owner selected; adapters must reject one they cannot send as. */
  identityKey: string;
  /** Provider draft to remove once the send is accepted. */
  draftKey: string | null;
  /** Message-ID header of `raw`, for reconciling an ambiguous send against the Sent mailbox. */
  messageId: string;
}

export interface SendOutcome {
  /**
   * accepted: the provider took responsibility for delivery.
   * rejected: definitely not sent; `error` explains.
   * unknown: the connection failed after the message may have been accepted.
   *          The engine must NOT retry automatically.
   */
  status: 'accepted' | 'rejected' | 'unknown';
  /** How the Sent copy came to exist, so the engine never appends a duplicate. */
  sentCopy: 'provider' | 'appended' | 'none';
  /** Envelope recipients the provider refused while accepting the rest. */
  rejectedRecipients?: string[];
  /** Set for `rejected` and `unknown`. A refused identity is returned as `rejected`, not thrown. */
  error?: { category: ErrorCategory; message: string };
}

/* ------------------------------------------------------------------ adapter */

export interface ProviderAdapter {
  readonly kind: ProviderKind;

  /** Capabilities of this specific account, known after `connect`. */
  capabilities(): ProviderCapabilities;

  /** Authenticate and verify the account is usable. Idempotent. */
  connect(signal: AbortSignal): Promise<void>;

  /** Release connections and timers. Safe to call repeatedly. */
  disconnect(): Promise<void>;

  /** Negotiated transport security of the primary connection, if known. */
  tlsInfo(): TlsInfo | null;

  listMailboxes(signal: AbortSignal): Promise<ProviderMailbox[]>;

  listIdentities(signal: AbortSignal): Promise<ProviderIdentity[]>;

  /**
   * Stream changes since `request.cursor`. The engine commits each batch and
   * its cursor in one transaction before pulling the next, so a crash resumes
   * without skipping or duplicating work. The baseline must be established so
   * that mail arriving during an initial sync is not missed. On stale
   * incremental state throw ProviderError('invalid_cursor'); the engine then
   * restarts with a null cursor and reconciles.
   */
  sync(request: SyncRequest, signal: AbortSignal): AsyncIterable<SyncBatch>;

  /** Complete RFC 5322 source of one message. Must not alter flags. */
  fetchRaw(key: string, signal: AbortSignal): Promise<Uint8Array>;

  /** Apply one mutation. Per-item outcomes; only throw for whole-request failures. */
  mutate(mutation: ProviderMutation, signal: AbortSignal): Promise<MutationOutcome>;

  /** Store a provider draft; resolves to its key. Requires `serverDrafts`. */
  saveDraft(request: SaveDraftRequest, signal: AbortSignal): Promise<{ key: string }>;

  /** Remove a provider draft. An unknown key is a no-op. */
  deleteDraft(key: string, signal: AbortSignal): Promise<void>;

  send(request: SendRequest, signal: AbortSignal): Promise<SendOutcome>;

  /**
   * Resolve when the provider signals that something changed (IMAP IDLE and
   * similar), or reject on abort. Optional: the engine falls back to polling.
   */
  waitForChanges?(signal: AbortSignal): Promise<void>;
}

/** Everything an adapter factory receives. Credentials come from the secret store, never the database. */
export interface AdapterContext<Config, Credentials> {
  /** Opaque account alias for logs (never the email address). */
  accountAlias: string;
  config: Config;
  credentials: Credentials;
  /** Persist rotated credentials (refreshed OAuth tokens). */
  saveCredentials(credentials: Credentials): Promise<void>;
  logger: AdapterLogger;
  now(): number;
  /**
   * Small adapter-private durable state, stored encrypted by the host and
   * purged with the account (e.g. the mock provider's snapshot). Not for
   * credentials and not for the sync cursor.
   */
  state: {
    load(): Promise<string | null>;
    save(value: string): Promise<void>;
  };
}

/* ------------------------------------------------------------------ factory */

/** What a factory derives from a create-account request. Both parts must be JSON-serializable. */
export interface ProviderAccountSetup {
  /** Persisted in the database. Must contain no secrets. */
  config: unknown;
  /** Persisted only in the secret store. */
  credentials: unknown;
  displayName: string;
  emailAddress: string;
  presetId: string | null;
}

export interface ProviderSetupContext {
  signal: AbortSignal;
  logger: AdapterLogger;
  now(): number;
  /** Result of this factory's own `oauth.complete`, when the request references an authorization. */
  authorization: unknown;
}

/** Loopback OAuth with a bring-your-own client. The host keeps `pending` in memory only. */
export interface ProviderOAuthFlow {
  begin(request: { clientId: string; clientSecret: string | undefined; redirectUri: string }): {
    authorizationUrl: string;
    /** Single-use, unguessable value echoed by the provider redirect. */
    state: string;
    /** Opaque flow state (PKCE verifier and client details). */
    pending: unknown;
  };
  complete(
    pending: unknown,
    code: string,
    signal: AbortSignal,
  ): Promise<{ authorization: unknown; emailAddress: string }>;
}

/**
 * How the host creates accounts and adapters for one provider kind. Each
 * provider package exports exactly one factory; the server composes them and
 * the engine uses only this interface.
 */
export interface ProviderFactory {
  readonly kind: ProviderKind;
  presets(): ProviderPreset[];
  /**
   * Validate the request, verify the account is reachable (without sending
   * mail) and derive what to persist. Throws ProviderError on failure.
   */
  setup(
    request: CreateAccountRequest,
    context: ProviderSetupContext,
  ): Promise<ProviderAccountSetup>;
  /** Validate the persisted config and credentials with a schema, then build an adapter. */
  createAdapter(context: AdapterContext<unknown, unknown>): ProviderAdapter;
  /** Step-by-step connection test that never sends mail. IMAP/SMTP only. */
  testConnection?(settings: ImapSmtpSettings, signal: AbortSignal): Promise<AccountTestResult>;
  oauth?: ProviderOAuthFlow;
}

/** Structured, content-free logging. Field values must be operation metadata only. */
export interface AdapterLogger {
  debug(event: string, fields?: Record<string, string | number | boolean | null>): void;
  info(event: string, fields?: Record<string, string | number | boolean | null>): void;
  warn(event: string, fields?: Record<string, string | number | boolean | null>): void;
  error(event: string, fields?: Record<string, string | number | boolean | null>): void;
}
