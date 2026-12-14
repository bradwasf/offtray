import { z } from 'zod';
import { AiModelList, AiSettings, AiTaskRequest, AiTaskResult } from './ai';
import { ProviderCapabilities, ProviderPreset, ServerEndpoint, TlsInfo } from './capabilities';
import {
  Account,
  ConversationDetail,
  ConversationSummary,
  Draft,
  DraftContent,
  EmailAddress,
  DraftKind,
  Mailbox,
  MessageBody,
  OutboxAction,
  OutboxItem,
  Preferences,
  Priority,
} from './domain';
import { ErrorCategory } from './errors';
import {
  CreateFolderRequest,
  CreateFolderRuleRequest,
  CreateFolderRuleResult,
  Folder,
  FolderList,
  UpdateFolderRequest,
} from './folders';
import { MicrosoftAccountRequest, MicrosoftTenant } from './microsoft';
import {
  AccountId,
  AttachmentId,
  ConversationId,
  Cursor,
  DraftId,
  FolderId,
  FolderRuleId,
  Instant,
  MailboxId,
  MessageId,
  OperationId,
  OutboxId,
  SessionId,
} from './ids';
import {
  PushDevice,
  PushKey,
  PushPreferences,
  PushState,
  PushSubscribeRequest,
  PushSubscriptionId,
  PushTestResult,
} from './push';

export const API_PREFIX = '/api/v1';

/* --------------------------------------------------------------------- auth */

export const ServerMode = z.enum(['desktop-host', 'headless']);
export type ServerMode = z.infer<typeof ServerMode>;

export const SessionInfo = z.object({
  sessionId: SessionId,
  deviceName: z.string(),
  kind: z.enum(['desktop', 'browser']),
  /** Must be echoed in the `X-CSRF-Token` header of every non-GET request. */
  csrfToken: z.string(),
  expiresAt: Instant,
  serverVersion: z.string(),
  apiVersion: z.string(),
  mode: ServerMode,
  /** True when the server runs on synthetic demo data. */
  demo: z.boolean(),
});
export type SessionInfo = z.infer<typeof SessionInfo>;

/** Exchange of the per-launch desktop bootstrap secret for a session cookie. Shell-only. */
export const DesktopExchangeRequest = z.object({
  bootstrapSecret: z.string().min(32).max(256),
  deviceName: z.string().min(1).max(64),
});
export type DesktopExchangeRequest = z.infer<typeof DesktopExchangeRequest>;

export const DeviceSession = z.object({
  id: SessionId,
  deviceName: z.string(),
  kind: z.enum(['desktop', 'browser']),
  createdAt: Instant,
  lastSeenAt: Instant,
  expiresAt: Instant,
  current: z.boolean(),
});
export type DeviceSession = z.infer<typeof DeviceSession>;

/* -------------------------------------------------- setup, devices, passkeys */

/**
 * Unauthenticated description of a server, so a client can tell what it is
 * talking to and which sign-in methods to offer. Reveals nothing about
 * accounts, mail or configuration.
 */
export const ServerMeta = z.object({
  product: z.literal('offtray'),
  apiVersion: z.string(),
  serverVersion: z.string(),
  mode: ServerMode,
  /** `needs_owner`: nobody has enrolled yet; the first-run setup must be completed with the console code. */
  setup: z.enum(['needs_owner', 'ready']),
  auth: z.object({
    /** At least one passkey is registered and usable on this origin: offer passkey sign-in. */
    passkeys: z.boolean(),
    /** This origin can register and use passkeys (HTTPS with a relying party configured), whether or not one exists yet. */
    passkeysAvailable: z.boolean(),
    /** A one-time code from the server console or from an already signed-in device can enrol this device. */
    enrollmentCode: z.boolean(),
    recoveryCode: z.boolean(),
  }),
});
export type ServerMeta = z.infer<typeof ServerMeta>;

/**
 * Enrol this device with a one-time code: the owner-setup code the server
 * prints on its console at first run, or a pairing code created on a device
 * that is already signed in. Single use, short lived, rate limited.
 */
export const EnrollRequest = z.object({
  code: z.string().min(8).max(256),
  deviceName: z.string().min(1).max(64),
});
export type EnrollRequest = z.infer<typeof EnrollRequest>;

export const PairingCode = z.object({
  /** Shown once. Grouped for typing, e.g. `K7QF-2M9X-TD4P`. */
  code: z.string(),
  expiresAt: Instant,
});
export type PairingCode = z.infer<typeof PairingCode>;

export const Passkey = z.object({
  id: z.string().min(1).max(128),
  name: z.string().max(64),
  createdAt: Instant,
  lastUsedAt: Instant.nullable(),
});
export type Passkey = z.infer<typeof Passkey>;

/** A WebAuthn ceremony in progress. `options` is the standard JSON form for `navigator.credentials`. */
export const PasskeyChallenge = z.object({
  challengeId: z.string().min(1).max(128),
  options: z.record(z.string(), z.unknown()),
});
export type PasskeyChallenge = z.infer<typeof PasskeyChallenge>;

/**
 * A registered passkey and the session it rotated to: registration is a
 * privilege change, so the session gets a new token, id and session token
 * (the sign-in time is kept). Replace the stored session token with
 * `session.csrfToken`.
 */
export const PasskeyRegistration = z.object({ passkey: Passkey, session: SessionInfo });
export type PasskeyRegistration = z.infer<typeof PasskeyRegistration>;

export const PasskeyRegisterVerify = z.object({
  challengeId: z.string().min(1).max(128),
  name: z.string().min(1).max(64),
  /** `PublicKeyCredential.toJSON()` of the created credential. */
  credential: z.record(z.string(), z.unknown()),
});

export const PasskeyLoginVerify = z.object({
  challengeId: z.string().min(1).max(128),
  deviceName: z.string().min(1).max(64),
  /** `PublicKeyCredential.toJSON()` of the assertion. */
  credential: z.record(z.string(), z.unknown()),
});

export const RecoveryStatus = z.object({
  remaining: z.number().int().nonnegative(),
  generatedAt: Instant.nullable(),
});
export type RecoveryStatus = z.infer<typeof RecoveryStatus>;

/** Fresh recovery codes. Returned exactly once; only hashes are stored. Generating new codes invalidates the old set. */
export const RecoveryCodes = z.object({ codes: z.array(z.string()), generatedAt: Instant });
export type RecoveryCodes = z.infer<typeof RecoveryCodes>;

export const RecoverySignIn = z.object({
  code: z.string().min(8).max(256),
  deviceName: z.string().min(1).max(64),
});

/**
 * How this server may be reached. Loopback is always allowed. Every other
 * origin must be listed explicitly: requests whose Host or Origin is not on
 * the list are rejected, and passkeys are bound to `relyingPartyId`.
 */
export const HostConfig = z.object({
  /** Exact HTTPS origins the owner has approved, e.g. `https://mail.example.com`. */
  origins: z.array(z.string().url()).max(8),
  /** WebAuthn relying-party ID. Changing it invalidates existing passkeys. Null until a remote origin is configured. */
  relyingPartyId: z.string().max(253).nullable(),
  /** Where the server is listening, for display only. */
  listen: z.object({
    loopbackOnly: z.boolean(),
    port: z.number().int(),
    tls: z.enum(['none', 'builtin']),
  }),
});
export type HostConfig = z.infer<typeof HostConfig>;

export const UpdateHostConfig = z.object({
  origins: z.array(z.string().url()).max(8),
  relyingPartyId: z.string().max(253).nullable(),
});

/* ------------------------------------------------------------------- health */

/** Unauthenticated liveness. Deliberately reveals nothing about accounts or configuration. */
export const Health = z.object({ status: z.literal('ok') });
export type Health = z.infer<typeof Health>;

export const ServerStatus = z.object({
  serverVersion: z.string(),
  apiVersion: z.string(),
  mode: ServerMode,
  demo: z.boolean(),
  startedAt: Instant,
  /** Storage encryption actually in effect, verified at startup. */
  storage: z.object({
    encrypted: z.boolean(),
    cipher: z.string(),
    schemaVersion: z.number().int(),
  }),
  accounts: z.array(
    z.object({ accountId: AccountId, phase: z.string(), pendingMutations: z.number().int() }),
  ),
  outboxPending: z.number().int().nonnegative(),
});
export type ServerStatus = z.infer<typeof ServerStatus>;

/* ----------------------------------------------------------------- accounts */

export const PasswordAuth = z.object({
  type: z.literal('password'),
  /** IMAP user name; also the SMTP user name when `smtpUsername` is absent. */
  username: z.string().min(1).max(320),
  /**
   * SMTP user name when it differs from the IMAP one. Some providers document
   * different forms for the two servers: Apple's iCloud Mail settings give the
   * name part of the address (without `@icloud.com`) for IMAP and the full
   * address for SMTP. Absent: SMTP uses `username`. Not a secret.
   */
  smtpUsername: z.string().min(1).max(320).optional(),
  /**
   * Full address to try ONCE for IMAP if the server rejects `username`. Sent
   * only by a client that derived `username` itself from a preset's documented
   * default (iCloud: the name part first, the full address if that fails),
   * never when the owner typed the user name. Must be `username` + `@` +
   * domain (and, when creating an account, equal `emailAddress`); the server
   * refuses anything else. At most two IMAP sign-in attempts result.
   */
  imapUsernameFallback: z.string().min(3).max(320).optional(),
  /** App-specific password where the provider offers one. Stored in the secret store, never in the database or logs. */
  password: z.string().min(1).max(1024),
});

export const ImapSmtpSettings = z.object({
  imap: ServerEndpoint,
  smtp: ServerEndpoint,
  auth: PasswordAuth,
  /**
   * Explicit owner approval to connect to loopback, private or link-local
   * addresses and non-standard ports (a self-run mail server). Always false
   * for public presets. Never relaxes TLS verification.
   */
  allowPrivateNetwork: z.boolean().default(false),
  /**
   * Extra PEM certificate authorities to trust for this account only (an
   * owner's private CA). The only trust customization: there is no way to
   * skip certificate or hostname verification.
   */
  extraCaPem: z.string().max(65_536).optional(),
});
export type ImapSmtpSettings = z.infer<typeof ImapSmtpSettings>;

export const CreateAccountRequest = z.discriminatedUnion('provider', [
  z.object({
    provider: z.literal('mock'),
    displayName: z.string().min(1).max(128).optional(),
    /** Which synthetic dataset to load. */
    dataset: z.enum(['demo', 'empty', 'large']).default('demo'),
  }),
  z.object({
    provider: z.literal('imap-smtp'),
    presetId: z.string().nullable(),
    displayName: z.string().min(1).max(128),
    emailAddress: z.string().min(3).max(320),
    settings: ImapSmtpSettings,
  }),
  z.object({
    provider: z.literal('gmail'),
    /** Reference to a completed loopback OAuth authorization held by the server. */
    authorizationId: z.string().min(1).max(128),
    displayName: z.string().min(1).max(128).optional(),
  }),
  MicrosoftAccountRequest,
]);
export type CreateAccountRequest = z.infer<typeof CreateAccountRequest>;

/**
 * New credentials for an existing account (re-authorisation), keeping its
 * local data: messages, folders, pins, snoozes, drafts and settings. For an
 * account restored without credentials, or whose password or OAuth grant
 * was revoked or changed. `provider` must be the account's own provider
 * (`validation_failed` otherwise). The new credentials are checked first (an
 * IMAP and SMTP sign-in, or the provider profile of an OAuth grant; a
 * failure is `provider_error`), they must belong to the same mailbox
 * (`conflict` otherwise), and nothing changes unless every check passes.
 * Needs a recent sign-in. Demo (mock) accounts have no credentials to renew.
 */
export const ReauthorizeAccountRequest = z.discriminatedUnion('provider', [
  z.object({
    provider: z.literal('imap-smtp'),
    /**
     * The new password or app password. Stored in the secret store, never in
     * the database, logs or responses. The IMAP user name, servers and
     * address stay as they are.
     */
    password: z.string().min(1).max(1024),
    /**
     * A new SMTP user name, when the provider uses a different one for
     * sending. Absent: keep the account's current SMTP user name. The IMAP
     * user name itself: the SMTP user name is the IMAP one again. Not a
     * secret.
     */
    smtpUsername: z.string().min(1).max(320).optional(),
  }),
  z.object({
    provider: z.literal('gmail'),
    /** A completed OAuth authorization (`startOAuth`) for the account's own mailbox. */
    authorizationId: z.string().min(1).max(128),
  }),
  z.object({
    provider: z.literal('microsoft-graph'),
    /** A completed OAuth authorization (`startOAuth`) for the account's own mailbox. */
    authorizationId: z.string().min(1).max(128),
  }),
]);
export type ReauthorizeAccountRequest = z.infer<typeof ReauthorizeAccountRequest>;

/** Result of a connection test. Never sends mail. */
export const AccountTestResult = z.object({
  ok: z.boolean(),
  steps: z.array(
    z.object({
      name: z.enum([
        'resolve',
        'imap_connect',
        'imap_auth',
        'imap_capabilities',
        'smtp_connect',
        'smtp_auth',
      ]),
      ok: z.boolean(),
      errorCategory: ErrorCategory.nullable(),
      message: z.string().nullable(),
      tls: TlsInfo.nullable(),
    }),
  ),
  capabilities: ProviderCapabilities.nullable(),
});
export type AccountTestResult = z.infer<typeof AccountTestResult>;

export const ProviderCatalog = z.object({ presets: z.array(ProviderPreset) });
export type ProviderCatalog = z.infer<typeof ProviderCatalog>;

/* ------------------------------------------------------------ conversations */

export const ViewId = z.enum([
  'inbox',
  'unread',
  'priority',
  'pinned',
  'snoozed',
  /** Archived mail. "Done" is the app's name for the provider archive operation. */
  'done',
  'drafts',
  'scheduled',
  'sent',
  'junk',
  'trash',
  'all',
]);
export type ViewId = z.infer<typeof ViewId>;

const queryBool = z.enum(['true', 'false']).transform((v) => v === 'true');

/**
 * Exactly one of `view`, `mailboxId` or `folderId` selects the list.
 * `accountId` narrows a unified view or a folder to one account.
 */
export const ConversationListQuery = z.object({
  view: ViewId.optional(),
  mailboxId: MailboxId.optional(),
  /** An app-only folder: its conversations not snoozed and not only in trash or junk (ADR 0025). */
  folderId: FolderId.optional(),
  accountId: AccountId.optional(),
  unread: queryBool.optional(),
  starred: queryBool.optional(),
  hasAttachment: queryBool.optional(),
  priority: Priority.optional(),
  after: Instant.optional(),
  before: Instant.optional(),
  cursor: Cursor.optional(),
  limit: z.coerce.number().int().min(1).max(200).default(50),
});
export type ConversationListQuery = z.infer<typeof ConversationListQuery>;

export const ConversationPage = z.object({
  items: z.array(ConversationSummary),
  nextCursor: Cursor.nullable(),
});
export type ConversationPage = z.infer<typeof ConversationPage>;

export const ViewCounts = z.object({
  /** Unread conversation counts per unified view. */
  unified: z.partialRecord(ViewId, z.number().int().nonnegative()),
  /** Unread inbox conversations per account. */
  accounts: z.record(z.string(), z.number().int().nonnegative()),
  /** Total items for views where a total is more useful than an unread count (drafts, snoozed, scheduled, pinned). */
  totals: z.partialRecord(ViewId, z.number().int().nonnegative()),
  /** Unread conversations per app-only folder, as its folder view lists them; every folder listed. */
  folders: z.record(z.string(), z.number().int().nonnegative()),
});
export type ViewCounts = z.infer<typeof ViewCounts>;

export const MessageBodyQuery = z.object({
  /** Explicit, per-request owner choice to fetch remote images for this one message. */
  remoteImages: queryBool.optional(),
});

export const RawHeaders = z.object({
  messageId: MessageId,
  /** Raw header block as text. Render as text only, never as markup. */
  headers: z.string(),
});
export type RawHeaders = z.infer<typeof RawHeaders>;

/* ------------------------------------------------------------------ actions */

export const ActionType = z.enum([
  /** Archive: leave the inbox, keep the mail. Never deletes. */
  'done',
  /** Return to the inbox from Done, trash or junk. */
  'restore',
  'mark_read',
  'mark_unread',
  'star',
  'unstar',
  'pin',
  'unpin',
  'trash',
  'spam',
  'not_spam',
  'move',
  'add_label',
  'remove_label',
  'snooze',
  'unsnooze',
  'set_priority',
  /** App-only: file in `folderId`, or take out of its folder with `folderId: null` (ADR 0025). */
  'set_folder',
]);
export type ActionType = z.infer<typeof ActionType>;

export const ActionRequest = z
  .object({
    /** Idempotency key: replaying the same request returns the original result. */
    operationId: OperationId,
    type: ActionType,
    conversationIds: z.array(ConversationId).max(500).default([]),
    /** Message-level targeting, for read/star within a conversation. */
    messageIds: z.array(MessageId).max(500).default([]),
    mailboxId: MailboxId.optional(),
    snoozeUntil: Instant.optional(),
    priority: Priority.optional(),
    /** For `set_folder`: the folder, or `null` to take the conversations out of their folder. */
    folderId: FolderId.nullable().optional(),
  })
  .refine((r) => r.conversationIds.length + r.messageIds.length > 0, {
    message: 'at least one conversation or message is required',
  })
  .refine((r) => r.type !== 'set_folder' || r.folderId !== undefined, {
    message: 'set_folder requires folderId (a folder id or null)',
    path: ['folderId'],
  });
export type ActionRequest = z.infer<typeof ActionRequest>;

export const ActionResult = z.object({
  operationId: OperationId,
  /** `queued`: accepted and applied locally, provider confirmation pending. */
  status: z.enum(['queued', 'applied', 'partially_failed', 'failed']),
  affectedConversationIds: z.array(ConversationId),
  undoable: z.boolean(),
  failures: z.array(z.object({ id: z.string(), category: ErrorCategory, message: z.string() })),
});
export type ActionResult = z.infer<typeof ActionResult>;

/* ------------------------------------------------------------------- drafts */

export const CreateDraftRequest = z.object({
  accountId: AccountId,
  kind: DraftKind,
  /** Source message for replies and forwards. Must belong to `accountId`. */
  inReplyToMessageId: MessageId.optional(),
  /** Omit to let the server prefill recipients, subject and quoted text from the source message. */
  content: DraftContent.partial().optional(),
});
export type CreateDraftRequest = z.infer<typeof CreateDraftRequest>;

export const UpdateDraftRequest = z.object({
  /** The revision the client last saw. A mismatch yields 409 with the current draft. */
  expectedRevision: z.number().int().positive(),
  content: DraftContent,
});
export type UpdateDraftRequest = z.infer<typeof UpdateDraftRequest>;

export const DraftList = z.object({ items: z.array(Draft) });
export type DraftList = z.infer<typeof DraftList>;

export const SendDraftRequest = z.object({
  idempotencyKey: OperationId,
  expectedRevision: z.number().int().positive(),
  /** Scheduled send time. Null sends after the Undo Send window. */
  sendAt: Instant.nullable().default(null),
});
export type SendDraftRequest = z.infer<typeof SendDraftRequest>;

export const OutboxList = z.object({ items: z.array(OutboxItem) });

/** One owner decision about an outbox item (see `OutboxItem.actions`). */
export const ResolveOutboxRequest = z.object({ action: OutboxAction });
export type ResolveOutboxRequest = z.infer<typeof ResolveOutboxRequest>;
export type OutboxList = z.infer<typeof OutboxList>;

/* ------------------------------------------------------------------- search */

export const SearchQuery = z.object({
  /** Free text plus structured filters: from:, to:, subject:, has:attachment, is:unread, is:starred, in:, after:, before:. */
  q: z.string().min(1).max(512),
  accountId: AccountId.optional(),
  cursor: Cursor.optional(),
  limit: z.coerce.number().int().min(1).max(100).default(30),
});
export type SearchQuery = z.infer<typeof SearchQuery>;

export const SearchPage = z.object({
  items: z.array(ConversationSummary),
  nextCursor: Cursor.nullable(),
  /** Filters the server understood, and parts of the query it ignored. */
  interpreted: z.object({
    text: z.string(),
    filters: z.array(z.object({ key: z.string(), value: z.string() })),
    warnings: z.array(z.string()),
  }),
  /** Search only covers mail held locally. */
  coverage: z.object({ complete: z.boolean(), oldestIndexedAt: Instant.nullable() }),
});
export type SearchPage = z.infer<typeof SearchPage>;

/* ------------------------------------------------------------- recipients */

export const RecipientSuggestQuery = z.object({
  q: z.string().min(1).max(128),
  accountId: AccountId.optional(),
  limit: z.coerce.number().int().min(1).max(20).default(8),
});

/** Correspondents derived from mail already held locally. Never leaves the server. */
export const RecipientSuggestions = z.object({ items: z.array(EmailAddress) });
export type RecipientSuggestions = z.infer<typeof RecipientSuggestions>;

/* -------------------------------------------------------------------- oauth */

/**
 * Bring-your-own OAuth client. The owner registers their own client with the
 * provider; nothing is brokered by the project. The client secret of an
 * installed-app client is stored in the secret store, never in the database.
 */
export const StartOAuthRequest = z.object({
  provider: z.enum(['gmail', 'microsoft-graph']),
  clientId: z.string().min(8).max(256),
  clientSecret: z.string().min(1).max(256).optional(),
  /** Microsoft only: the Entra tenant to sign in with (default `common`). */
  tenant: MicrosoftTenant.optional(),
});
export type StartOAuthRequest = z.infer<typeof StartOAuthRequest>;

/** The redirect URI the owner must register with the provider before creating an OAuth client. */
export const OAuthRedirect = z.object({ redirectUri: z.string().url() });
export type OAuthRedirect = z.infer<typeof OAuthRedirect>;

export const OAuthAuthorization = z.object({
  authorizationId: z.string(),
  /** Provider consent URL to open in the system browser on an explicit click. Present while pending. */
  authorizationUrl: z.string().url().nullable(),
  /** Exact loopback redirect URI to register with the provider. */
  redirectUri: z.string().url(),
  status: z.enum(['pending', 'complete', 'denied', 'failed', 'expired']),
  /** Address of the authorized mailbox once complete. */
  emailAddress: z.string().nullable(),
  message: z.string().nullable(),
});
export type OAuthAuthorization = z.infer<typeof OAuthAuthorization>;

/* ------------------------------------------------------------------ routing */

export interface RouteDef<
  Params extends z.ZodType | undefined = z.ZodType | undefined,
  Query extends z.ZodType | undefined = z.ZodType | undefined,
  Body extends z.ZodType | undefined = z.ZodType | undefined,
  Res extends z.ZodType | undefined = z.ZodType | undefined,
> {
  method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
  /** Path below API_PREFIX, with `:name` placeholders. */
  path: string;
  /**
   * `session`: the session cookie AND the session token in the `X-CSRF-Token`
   *   header (`CSRF_HEADER`) on every request, GET and the event stream
   *   included: the cookie alone never authenticates (another service on the
   *   same loopback host may see it). Missing or wrong: `401 unauthenticated`.
   *   The token is `SessionInfo.csrfToken`, issued only by the sign-in routes
   *   and by `passkeyRegisterVerify` (rotation). Non-GET also needs `Origin`.
   * `public`: no session; strictly rate limited, Host and Origin still checked.
   * `bootstrap`: desktop sidecar exchange only.
   * `oauth_callback`: sessionless browser redirect authenticated by its single-use `state`.
   */
  auth: 'public' | 'bootstrap' | 'oauth_callback' | 'session';
  params?: Params;
  query?: Query;
  body?: Body;
  /** JSON response schema. Undefined for 204 and for binary/stream responses. */
  response?: Res;
}

const route = <
  P extends z.ZodType | undefined = undefined,
  Q extends z.ZodType | undefined = undefined,
  B extends z.ZodType | undefined = undefined,
  R extends z.ZodType | undefined = undefined,
>(
  def: RouteDef<P, Q, B, R>,
): RouteDef<P, Q, B, R> => def;

const accountParams = z.object({ accountId: AccountId });
const conversationParams = z.object({ conversationId: ConversationId });
const messageParams = z.object({ messageId: MessageId });
const draftParams = z.object({ draftId: DraftId });
const folderParams = z.object({ folderId: FolderId });

/**
 * The complete v1 HTTP surface. The server registers exactly these routes and
 * the web client calls them through this table, so the two cannot drift.
 * `GET /healthz` (outside the prefix) is the only other endpoint.
 */
export const routes = {
  // auth
  desktopExchange: route({
    method: 'POST',
    path: '/auth/desktop/exchange',
    auth: 'bootstrap',
    body: DesktopExchangeRequest,
    response: SessionInfo,
  }),
  getSession: route({
    method: 'GET',
    path: '/auth/session',
    auth: 'session',
    response: SessionInfo,
  }),
  getMeta: route({ method: 'GET', path: '/meta', auth: 'public', response: ServerMeta }),
  enroll: route({
    method: 'POST',
    path: '/auth/enroll',
    auth: 'public',
    body: EnrollRequest,
    response: SessionInfo,
  }),
  createPairingCode: route({
    method: 'POST',
    path: '/auth/pairing-codes',
    auth: 'session',
    response: PairingCode,
  }),
  /** Invalidates every unused pairing code. */
  cancelPairingCodes: route({ method: 'DELETE', path: '/auth/pairing-codes', auth: 'session' }),
  passkeyRegisterOptions: route({
    method: 'POST',
    path: '/auth/passkeys/register/options',
    auth: 'session',
    response: PasskeyChallenge,
  }),
  /** Needs a recent sign-in. Rotates the session: store `session.csrfToken`. */
  passkeyRegisterVerify: route({
    method: 'POST',
    path: '/auth/passkeys/register/verify',
    auth: 'session',
    body: PasskeyRegisterVerify,
    response: PasskeyRegistration,
  }),
  passkeyLoginOptions: route({
    method: 'POST',
    path: '/auth/passkeys/login/options',
    auth: 'public',
    response: PasskeyChallenge,
  }),
  passkeyLoginVerify: route({
    method: 'POST',
    path: '/auth/passkeys/login/verify',
    auth: 'public',
    body: PasskeyLoginVerify,
    response: SessionInfo,
  }),
  listPasskeys: route({
    method: 'GET',
    path: '/auth/passkeys',
    auth: 'session',
    response: z.object({ items: z.array(Passkey) }),
  }),
  deletePasskey: route({
    method: 'DELETE',
    path: '/auth/passkeys/:passkeyId',
    auth: 'session',
    params: z.object({ passkeyId: z.string().min(1).max(128) }),
  }),
  getRecoveryStatus: route({
    method: 'GET',
    path: '/auth/recovery-codes',
    auth: 'session',
    response: RecoveryStatus,
  }),
  regenerateRecoveryCodes: route({
    method: 'POST',
    path: '/auth/recovery-codes',
    auth: 'session',
    response: RecoveryCodes,
  }),
  recoverySignIn: route({
    method: 'POST',
    path: '/auth/recovery',
    auth: 'public',
    body: RecoverySignIn,
    response: SessionInfo,
  }),
  getHostConfig: route({ method: 'GET', path: '/host', auth: 'session', response: HostConfig }),
  updateHostConfig: route({
    method: 'PUT',
    path: '/host',
    auth: 'session',
    body: UpdateHostConfig,
    response: HostConfig,
  }),
  logout: route({ method: 'POST', path: '/auth/logout', auth: 'session' }),
  listDevices: route({
    method: 'GET',
    path: '/auth/devices',
    auth: 'session',
    response: z.object({ items: z.array(DeviceSession) }),
  }),
  revokeDevice: route({
    method: 'DELETE',
    path: '/auth/devices/:sessionId',
    auth: 'session',
    params: z.object({ sessionId: SessionId }),
  }),

  // status and settings
  getStatus: route({ method: 'GET', path: '/status', auth: 'session', response: ServerStatus }),
  getPreferences: route({
    method: 'GET',
    path: '/preferences',
    auth: 'session',
    response: Preferences,
  }),
  updatePreferences: route({
    method: 'PATCH',
    path: '/preferences',
    auth: 'session',
    body: Preferences.partial(),
    response: Preferences,
  }),

  // providers and accounts
  getProviderCatalog: route({
    method: 'GET',
    path: '/providers',
    auth: 'session',
    response: ProviderCatalog,
  }),
  listAccounts: route({
    method: 'GET',
    path: '/accounts',
    auth: 'session',
    response: z.object({ items: z.array(Account) }),
  }),
  /** `allowPrivateNetwork: true` needs a recent sign-in (`forbidden`). */
  testAccount: route({
    method: 'POST',
    path: '/accounts/test',
    auth: 'session',
    body: ImapSmtpSettings,
    response: AccountTestResult,
  }),
  /** IMAP/SMTP with `allowPrivateNetwork: true` needs a recent sign-in (`forbidden`). */
  createAccount: route({
    method: 'POST',
    path: '/accounts',
    auth: 'session',
    body: CreateAccountRequest,
    response: Account,
  }),
  updateAccount: route({
    method: 'PATCH',
    path: '/accounts/:accountId',
    auth: 'session',
    params: accountParams,
    body: z.object({
      displayName: z.string().min(1).max(128).optional(),
      colorIndex: z.number().int().min(0).max(7).optional(),
      paused: z.boolean().optional(),
    }),
    response: Account,
  }),
  /** Removes the account and its local cache from this server. Never deletes mail at the provider. */
  deleteAccount: route({
    method: 'DELETE',
    path: '/accounts/:accountId',
    auth: 'session',
    params: accountParams,
  }),
  syncAccount: route({
    method: 'POST',
    path: '/accounts/:accountId/sync',
    auth: 'session',
    params: accountParams,
  }),
  /**
   * Gives an existing account new credentials and keeps its local data. A
   * sensitive change: `403 forbidden` without a recent sign-in. On success
   * its sync resumes (unless paused) and the error state is cleared.
   */
  reauthorizeAccount: route({
    method: 'POST',
    path: '/accounts/:accountId/reauthorize',
    auth: 'session',
    params: accountParams,
    body: ReauthorizeAccountRequest,
    response: Account,
  }),
  listMailboxes: route({
    method: 'GET',
    path: '/mailboxes',
    auth: 'session',
    query: z.object({ accountId: AccountId.optional() }),
    response: z.object({ items: z.array(Mailbox) }),
  }),

  // provider authorization (bring-your-own OAuth client, loopback redirect)
  getOAuthRedirect: route({
    method: 'GET',
    path: '/oauth/redirect-uri',
    auth: 'session',
    response: OAuthRedirect,
  }),
  startOAuth: route({
    method: 'POST',
    path: '/oauth/authorizations',
    auth: 'session',
    body: StartOAuthRequest,
    response: OAuthAuthorization,
  }),
  getOAuthAuthorization: route({
    method: 'GET',
    path: '/oauth/authorizations/:authorizationId',
    auth: 'session',
    params: z.object({ authorizationId: z.string().min(1).max(128) }),
    response: OAuthAuthorization,
  }),
  /** Redirect target for the provider. Returns a small static HTML page; reveals nothing without a valid pending `state`. */
  oauthCallback: route({
    method: 'GET',
    path: '/oauth/callback',
    auth: 'oauth_callback',
    query: z.object({
      state: z.string().max(512).optional(),
      code: z.string().max(4096).optional(),
      error: z.string().max(256).optional(),
    }),
  }),

  // reading
  listConversations: route({
    method: 'GET',
    path: '/conversations',
    auth: 'session',
    query: ConversationListQuery,
    response: ConversationPage,
  }),
  getViewCounts: route({
    method: 'GET',
    path: '/conversations/counts',
    auth: 'session',
    response: ViewCounts,
  }),
  getConversation: route({
    method: 'GET',
    path: '/conversations/:conversationId',
    auth: 'session',
    params: conversationParams,
    response: ConversationDetail,
  }),
  getMessageBody: route({
    method: 'GET',
    path: '/messages/:messageId/body',
    auth: 'session',
    params: messageParams,
    query: MessageBodyQuery,
    response: MessageBody,
  }),
  getMessageHeaders: route({
    method: 'GET',
    path: '/messages/:messageId/headers',
    auth: 'session',
    params: messageParams,
    response: RawHeaders,
  }),
  /** Binary download. Always `Content-Disposition: attachment` and `X-Content-Type-Options: nosniff` unless `inline=true` and the type is inert. */
  getAttachment: route({
    method: 'GET',
    path: '/messages/:messageId/attachments/:attachmentId',
    auth: 'session',
    params: z.object({ messageId: MessageId, attachmentId: AttachmentId }),
    query: z.object({ inline: queryBool.optional() }),
  }),
  /**
   * The original message source (RFC 5322 bytes) as a download, never shown
   * inline: `application/octet-stream`, `Content-Disposition: attachment`,
   * `nosniff`. Offered for messages that cannot be displayed safely.
   */
  getMessageSource: route({
    method: 'GET',
    path: '/messages/:messageId/source',
    auth: 'session',
    params: messageParams,
  }),
  search: route({
    method: 'GET',
    path: '/search',
    auth: 'session',
    query: SearchQuery,
    response: SearchPage,
  }),

  // triage
  performAction: route({
    method: 'POST',
    path: '/actions',
    auth: 'session',
    body: ActionRequest,
    response: ActionResult,
  }),
  undoAction: route({
    method: 'POST',
    path: '/actions/:operationId/undo',
    auth: 'session',
    params: z.object({ operationId: OperationId }),
    response: ActionResult,
  }),

  // composing
  listDrafts: route({
    method: 'GET',
    path: '/drafts',
    auth: 'session',
    query: z.object({ accountId: AccountId.optional() }),
    response: DraftList,
  }),
  createDraft: route({
    method: 'POST',
    path: '/drafts',
    auth: 'session',
    body: CreateDraftRequest,
    response: Draft,
  }),
  getDraft: route({
    method: 'GET',
    path: '/drafts/:draftId',
    auth: 'session',
    params: draftParams,
    response: Draft,
  }),
  updateDraft: route({
    method: 'PUT',
    path: '/drafts/:draftId',
    auth: 'session',
    params: draftParams,
    body: UpdateDraftRequest,
    response: Draft,
  }),
  deleteDraft: route({
    method: 'DELETE',
    path: '/drafts/:draftId',
    auth: 'session',
    params: draftParams,
  }),
  /** Raw upload. Body is the file bytes; filename and type come from the `X-Filename` (URI-encoded) and `Content-Type` headers. */
  addDraftAttachment: route({
    method: 'POST',
    path: '/drafts/:draftId/attachments',
    auth: 'session',
    params: draftParams,
    response: Draft,
  }),
  removeDraftAttachment: route({
    method: 'DELETE',
    path: '/drafts/:draftId/attachments/:attachmentId',
    auth: 'session',
    params: z.object({ draftId: DraftId, attachmentId: AttachmentId }),
    response: Draft,
  }),
  suggestRecipients: route({
    method: 'GET',
    path: '/recipients',
    auth: 'session',
    query: RecipientSuggestQuery,
    response: RecipientSuggestions,
  }),
  sendDraft: route({
    method: 'POST',
    path: '/drafts/:draftId/send',
    auth: 'session',
    params: draftParams,
    body: SendDraftRequest,
    response: OutboxItem,
  }),
  listOutbox: route({ method: 'GET', path: '/outbox', auth: 'session', response: OutboxList }),
  /** Cancels a message still in its Undo Send window or scheduled; the draft is restored. */
  cancelOutboxItem: route({
    method: 'POST',
    path: '/outbox/:outboxId/cancel',
    auth: 'session',
    params: z.object({ outboxId: OutboxId }),
    response: OutboxItem,
  }),
  /**
   * The owner's decision about an item that waits for one (`actions`): a
   * send with an uncertain outcome, or a scheduled send held after its time
   * passed while the server was offline. `409 conflict` when the item does
   * not offer that action (any more).
   */
  resolveOutboxItem: route({
    method: 'POST',
    path: '/outbox/:outboxId/resolve',
    auth: 'session',
    params: z.object({ outboxId: OutboxId }),
    body: ResolveOutboxRequest,
    response: OutboxItem,
  }),

  // app-only folders and routing rules (ADR 0025); every change emits `changed` with scope `folders`
  /** Every folder with its rules and counts, by position. */
  listFolders: route({
    method: 'GET',
    path: '/folders',
    auth: 'session',
    response: FolderList,
  }),
  /** `conflict` when the name is taken (ignoring case) or 100 folders exist. Appended last. */
  createFolder: route({
    method: 'POST',
    path: '/folders',
    auth: 'session',
    body: CreateFolderRequest,
    response: Folder,
  }),
  updateFolder: route({
    method: 'PATCH',
    path: '/folders/:folderId',
    auth: 'session',
    params: folderParams,
    body: UpdateFolderRequest,
    response: Folder,
  }),
  /**
   * Deletes the folder, its rules and its memberships: its conversations
   * return to the Inbox. Nothing changes at any provider.
   */
  deleteFolder: route({
    method: 'DELETE',
    path: '/folders/:folderId',
    auth: 'session',
    params: folderParams,
  }),
  createFolderRule: route({
    method: 'POST',
    path: '/folders/:folderId/rules',
    auth: 'session',
    params: folderParams,
    body: CreateFolderRuleRequest,
    response: CreateFolderRuleResult,
  }),
  /** Already-filed conversations stay where they are. */
  deleteFolderRule: route({
    method: 'DELETE',
    path: '/folders/:folderId/rules/:ruleId',
    auth: 'session',
    params: z.object({ folderId: FolderId, ruleId: FolderRuleId }),
  }),

  // local AI (optional, off by default; see docs/features/local-ai.md)
  getAiSettings: route({
    method: 'GET',
    path: '/ai/settings',
    auth: 'session',
    response: AiSettings,
  }),
  /**
   * Rejects an endpoint that is not loopback (`validation_failed` on `endpoint`).
   * Changing the endpoint or turning AI on needs a recent sign-in (`forbidden`).
   */
  updateAiSettings: route({
    method: 'PUT',
    path: '/ai/settings',
    auth: 'session',
    body: AiSettings,
    response: AiSettings,
  }),
  /** Models installed on the local server. `conflict` while AI is off; `unavailable` when it cannot be reached. */
  listAiModels: route({
    method: 'GET',
    path: '/ai/models',
    auth: 'session',
    response: AiModelList,
  }),
  /**
   * Runs one task over a conversation and returns a validated suggestion.
   * Read-only: it never changes, sends or fetches anything. One task runs at
   * a time; `rate_limited` when the small queue is full.
   */
  runAiTask: route({
    method: 'POST',
    path: '/ai/tasks',
    auth: 'session',
    body: AiTaskRequest,
    response: AiTaskResult,
  }),
  /** Stops a running or queued task. Succeeds when there is no such task. */
  cancelAiTask: route({
    method: 'POST',
    path: '/ai/tasks/:taskId/cancel',
    auth: 'session',
    params: z.object({ taskId: OperationId }),
  }),

  // push notifications (see push.ts)
  /** Key, preferences and subscribed devices, for Settings. */
  getPushState: route({ method: 'GET', path: '/push', auth: 'session', response: PushState }),
  /** Creates the server's VAPID key on first use (idempotent); returns its public half. */
  enablePush: route({ method: 'POST', path: '/push/key', auth: 'session', response: PushKey }),
  /**
   * Registers the browser's subscription for this device session (replacing
   * the session's previous one; an endpoint already known moves to this
   * session). `validation_failed` for an endpoint outside the allowlisted
   * push services or malformed keys; `409 conflict` at `maxDevices`.
   */
  createPushSubscription: route({
    method: 'POST',
    path: '/push/subscriptions',
    auth: 'session',
    body: PushSubscribeRequest,
    response: PushDevice,
  }),
  deletePushSubscription: route({
    method: 'DELETE',
    path: '/push/subscriptions/:subscriptionId',
    auth: 'session',
    params: z.object({ subscriptionId: PushSubscriptionId }),
  }),
  /** Sends `{"v":1,"kind":"test"}` to this session's subscriptions now. `409 conflict` if there are none. */
  testPush: route({
    method: 'POST',
    path: '/push/test',
    auth: 'session',
    response: PushTestResult,
  }),
  updatePushPreferences: route({
    method: 'PATCH',
    path: '/push/preferences',
    auth: 'session',
    body: PushPreferences.partial(),
    response: PushPreferences,
  }),

  /** Server-sent events stream of `ServerEvent`. */
  events: route({ method: 'GET', path: '/events', auth: 'session' }),
} as const;

export type RouteName = keyof typeof routes;

/**
 * Request header carrying the session token (`SessionInfo.csrfToken`) on
 * EVERY session route, GET and the event stream included. The name is kept
 * for compatibility; it is the second credential next to the cookie.
 */
export const CSRF_HEADER = 'x-csrf-token';
/** Session cookie name on loopback HTTP. HTTPS deployments use the `__Host-` prefixed name. */
export const SESSION_COOKIE = 'offtray_session';
export const SESSION_COOKIE_SECURE = '__Host-offtray_session';
