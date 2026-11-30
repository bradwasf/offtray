/**
 * The engine boundary.
 *
 * `MailEngine` is everything the HTTP layer needs that involves providers,
 * parsing, queues or schedulers. Plain reads (conversation lists, mailboxes,
 * counts, drafts, preferences, device sessions) go straight to `@shm/storage`.
 * The server depends on this interface only, never on engine internals.
 */
import type {
  Account,
  AccountId,
  AccountTestResult,
  ActionRequest,
  ActionResult,
  ApiErrorCode,
  AttachmentId,
  AttachmentMeta,
  CreateAccountRequest,
  CreateDraftRequest,
  Draft,
  DraftId,
  EmailAddress,
  ImapSmtpSettings,
  MessageBody,
  MessageId,
  OAuthAuthorization,
  OperationId,
  OutboxId,
  OutboxItem,
  ProviderCatalog,
  RawHeaders,
  SearchPage,
  SearchQuery,
  SendDraftRequest,
  ServerEvent,
  StartOAuthRequest,
  UpdateDraftRequest,
} from '@shm/contracts';

/** Failure the HTTP layer maps one-to-one onto an `ApiError`. The message is display-safe. */
export class EngineError extends Error {
  readonly code: ApiErrorCode;
  /** Extra structured, non-sensitive payload (e.g. the current draft on a revision conflict). */
  readonly details: unknown;

  constructor(code: ApiErrorCode, safeMessage: string, details?: unknown) {
    super(safeMessage);
    this.name = 'EngineError';
    this.code = code;
    this.details = details;
  }
}

export interface AttachmentContent {
  meta: AttachmentMeta;
  content: Uint8Array;
}

export interface DraftAttachmentUpload {
  filename: string;
  mimeType: string;
  content: Uint8Array;
}

export interface MailEngine {
  /** Recover queues left by a previous run, then start sync workers and schedulers. */
  start(): Promise<void>;
  /** Stop workers and schedulers, let in-flight transactions finish, disconnect providers. Idempotent. */
  stop(): Promise<void>;
  /** Subscribe to events for the SSE stream. Returns an unsubscribe function. Events never carry mail content. */
  subscribe(listener: (event: ServerEvent) => void): () => void;

  /* accounts */
  providerCatalog(): ProviderCatalog;
  /** Accounts with live sync state merged in. */
  listAccounts(): Account[];
  createAccount(request: CreateAccountRequest): Promise<Account>;
  updateAccount(
    accountId: AccountId,
    patch: { displayName?: string; colorIndex?: number; paused?: boolean },
  ): Promise<Account>;
  /** Stops the worker, deletes credentials from the secret store and purges local data. Never touches provider mail. */
  removeAccount(accountId: AccountId): Promise<void>;
  /** Ask for a sync soon. Coalesces with one already running; never overlaps. */
  requestSync(accountId: AccountId): void;
  /** Connection test that never sends mail. */
  testImapSmtp(settings: ImapSmtpSettings): Promise<AccountTestResult>;

  /* provider authorization (bring-your-own OAuth client, loopback redirect) */
  startOAuth(request: StartOAuthRequest, redirectUri: string): Promise<OAuthAuthorization>;
  getOAuthAuthorization(authorizationId: string): OAuthAuthorization;
  /** Handle the provider redirect. Returns only whether to show the success or failure page. */
  completeOAuth(query: { state?: string; code?: string; error?: string }): Promise<{ ok: boolean }>;

  /* reading */
  /** Fetches and parses the body on demand, then sanitizes at read time. */
  getMessageBody(messageId: MessageId, options: { remoteImages: boolean }): Promise<MessageBody>;
  getRawHeaders(messageId: MessageId): Promise<RawHeaders>;
  /** `attachmentId` must belong to `messageId`; otherwise `not_found`. */
  openAttachment(messageId: MessageId, attachmentId: AttachmentId): Promise<AttachmentContent>;
  search(query: SearchQuery): SearchPage;
  suggestRecipients(query: { q: string; accountId?: AccountId; limit: number }): EmailAddress[];
  /** Unread inbox conversations across accounts, for the Dock badge. */
  unreadInboxCount(): number;

  /* triage */
  /** Idempotent on `operationId`: a replay returns the stored result. */
  performAction(request: ActionRequest): Promise<ActionResult>;
  undoAction(operationId: OperationId): Promise<ActionResult>;

  /* composing */
  createDraft(request: CreateDraftRequest): Promise<Draft>;
  /** Throws EngineError('conflict', ..., currentDraft) when the revision is stale. */
  updateDraft(draftId: DraftId, request: UpdateDraftRequest): Promise<Draft>;
  deleteDraft(draftId: DraftId): Promise<void>;
  addDraftAttachment(draftId: DraftId, upload: DraftAttachmentUpload): Promise<Draft>;
  removeDraftAttachment(draftId: DraftId, attachmentId: AttachmentId): Promise<Draft>;
  /** Queues the send behind the Undo Send window or at `sendAt`. Idempotent on `idempotencyKey`. */
  sendDraft(draftId: DraftId, request: SendDraftRequest): Promise<OutboxItem>;
  listOutbox(): OutboxItem[];
  /** Cancels a send that has not been handed to the provider and restores its draft. */
  cancelOutboxItem(outboxId: OutboxId): Promise<OutboxItem>;
}

/**
 * Dependencies of `createMailEngine(deps): MailEngine`, exported from the
 * package index. The server is the composition root and supplies them.
 * `store` is a `Store` from `@shm/storage`; `secrets` a `SecretStore` from
 * `@shm/security`; `providers` the `ProviderFactory` of every enabled provider.
 * Optional fields may be added, required ones may not change without the lead.
 */
export interface EngineDepsShape<StoreT, SecretStoreT, FactoryT> {
  store: StoreT;
  secrets: SecretStoreT;
  providers: FactoryT[];
  logger: EngineLogger;
  /** Epoch milliseconds. Defaults to Date.now. */
  now?: () => number;
  /** Uniform [0, 1). Defaults to a CSPRNG-backed source. */
  random?: () => number;
}

/** Content-free structured logger. Field values are operation metadata only. */
export interface EngineLogger {
  debug(event: string, fields?: Record<string, string | number | boolean | null>): void;
  info(event: string, fields?: Record<string, string | number | boolean | null>): void;
  warn(event: string, fields?: Record<string, string | number | boolean | null>): void;
  error(event: string, fields?: Record<string, string | number | boolean | null>): void;
}
