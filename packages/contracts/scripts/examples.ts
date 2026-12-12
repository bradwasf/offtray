/**
 * Hand-written, synthetic golden examples for every component of
 * `openapi.json`. `export-openapi.ts` validates each one with its Zod schema,
 * checks coverage (every discriminated-union variant, null and non-null for
 * every nullable field, absent and present for every optional or defaulted
 * field) and writes them to `examples.json`, which the Rust contract tests
 * round-trip.
 *
 * Conventions: timestamps have exactly millisecond precision; `canonical` is
 * given only when a conforming serializer emits something different from
 * `value` (defaults filled in, query numbers as numbers). Reserved domains
 * only (`example.com`, `example.org`, `*.test`).
 */
import { type z } from 'zod';
import * as c from '../src';

export interface ExampleEntry {
  name: string;
  value: unknown;
  canonical?: unknown;
}

export interface ExampleGroup {
  schema: z.ZodType;
  entries: ExampleEntry[];
}

const group = <S extends z.ZodType>(
  schema: S,
  ...entries: Array<{ name: string; value: z.input<S>; canonical?: z.input<S> }>
): ExampleGroup => ({ schema, entries });

type In<S extends z.ZodType> = z.input<S>;

/** Route schemas are optional in the route table's type; these ones exist. */
function defined<T>(value: T | undefined): T {
  if (value === undefined) throw new Error('route schema missing');
  return value;
}

/* ------------------------------------------------------------ shared values */

const ACCOUNT = '01JK3V7Q9ZACCT000000000001';
const ACCOUNT_2 = '01JK3V7Q9ZACCT000000000002';
const IDENTITY = '01JK3V7Q9ZIDNT000000000001';
const MAILBOX_INBOX = '01JK3V7Q9ZMBOX000000000001';
const MAILBOX_PROJECTS = '01JK3V7Q9ZMBOX000000000002';
const MAILBOX_PARENT = '01JK3V7Q9ZMBOX000000000003';
const CONVERSATION = '01JK3V7Q9ZCONV000000000001';
const CONVERSATION_2 = '01JK3V7Q9ZCONV000000000002';
const MESSAGE = '01JK3V7Q9ZMESG000000000001';
const MESSAGE_2 = '01JK3V7Q9ZMESG000000000002';
const ATTACHMENT = '01JK3V7Q9ZATCH000000000001';
const DRAFT = '01JK3V7Q9ZDRFT000000000001';
const OUTBOX = '01JK3V7Q9ZOUTB000000000001';
const FOLDER = '01JK3V7Q9ZFLDR000000000001';
const FOLDER_2 = '01JK3V7Q9ZFLDR000000000002';
const FOLDER_RULE = '01JK3V7Q9ZFRUL000000000001';
const FOLDER_RULE_2 = '01JK3V7Q9ZFRUL000000000002';
const OPERATION = 'op_7f3c9a1e-5b2d-4c8e-9f10-2a3b4c5d6e7f';
const SESSION = '01JK3V7Q9ZSESN000000000001';
const CURSOR = 'eyJrIjoiMjAyNi0wMS0zMVQwOTozMDowMC4wMDBaIiwiaSI6IjAxSkszVjdRIn0';

const T0 = '2026-01-31T09:30:00.000Z';
const T1 = '2026-01-31T10:15:42.123Z';
const T2 = '2026-02-01T08:00:00.000Z';
const T3 = '2025-11-02T23:59:59.999Z';

const alice: In<typeof c.EmailAddress> = { name: 'Alice Example', address: 'alice@example.com' };
const bob: In<typeof c.EmailAddress> = { name: null, address: 'bob@example.org' };
const carol: In<typeof c.EmailAddress> = { name: 'Carol Test', address: 'carol@mail.example.test' };

const tlsHybrid: In<typeof c.TlsInfo> = {
  protocol: 'TLSv1.3',
  cipher: 'TLS_AES_256_GCM_SHA384',
  keyExchangeGroup: 'X25519MLKEM768',
  postQuantum: true,
};
const tlsUnknownGroup: In<typeof c.TlsInfo> = {
  protocol: 'TLSv1.2',
  cipher: 'TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256',
  keyExchangeGroup: null,
  postQuantum: false,
};

const labelsCaps: In<typeof c.ProviderCapabilities> = {
  mailboxModel: 'labels',
  nativeThreads: true,
  archive: true,
  trash: true,
  spam: true,
  move: false,
  copy: false,
  star: true,
  serverDrafts: true,
  serverSearch: true,
  push: false,
  automaticSentCopy: true,
  createMailbox: true,
  sendAs: true,
  incrementalSync: 'history',
};

const foldersCaps: In<typeof c.ProviderCapabilities> = {
  mailboxModel: 'folders',
  nativeThreads: false,
  archive: true,
  trash: true,
  spam: true,
  move: true,
  copy: true,
  star: true,
  serverDrafts: true,
  serverSearch: false,
  push: true,
  automaticSentCopy: false,
  createMailbox: true,
  sendAs: false,
  incrementalSync: 'condstore',
};

const syncHealthy: In<typeof c.SyncState> = {
  phase: 'incremental',
  lastSuccessAt: T1,
  lastAttemptAt: T1,
  nextRetryAt: T2,
  errorCategory: 'transient',
  errorMessage: 'The provider did not answer in time.',
  pendingMutations: 2,
  failedMutations: 1,
  progress: { done: 1200, total: 4800 },
  coverage: { oldestSyncedAt: T3, complete: false, messageCount: 1200 },
  tls: tlsHybrid,
};

const syncFresh: In<typeof c.SyncState> = {
  phase: 'idle',
  lastSuccessAt: null,
  lastAttemptAt: null,
  nextRetryAt: null,
  errorCategory: null,
  errorMessage: null,
  pendingMutations: 0,
  failedMutations: 0,
  progress: null,
  coverage: { oldestSyncedAt: null, complete: true, messageCount: 0 },
  tls: null,
};

const syncInitial: In<typeof c.SyncState> = {
  ...syncFresh,
  phase: 'initial',
  lastAttemptAt: T0,
  progress: { done: 40, total: null },
  tls: tlsUnknownGroup,
};

const identity: In<typeof c.Identity> = {
  id: IDENTITY,
  accountId: ACCOUNT,
  name: 'Alice Example',
  address: 'alice@example.com',
  isDefault: true,
  providerConfirmed: true,
  signatureText: 'Alice\nExample Org',
};

const account: In<typeof c.Account> = {
  id: ACCOUNT,
  provider: 'gmail',
  presetId: null,
  displayName: 'Personal',
  emailAddress: 'alice@example.com',
  colorIndex: 0,
  capabilities: labelsCaps,
  identities: [identity],
  sync: syncHealthy,
  createdAt: T3,
};

const folderRuleSender: In<typeof c.FolderRule> = {
  id: FOLDER_RULE,
  folderId: FOLDER,
  kind: 'sender',
  value: 'news@example.org',
  accountId: ACCOUNT,
  createdAt: T3,
};

const folderRuleTopic: In<typeof c.FolderRule> = {
  id: FOLDER_RULE_2,
  folderId: FOLDER,
  kind: 'topic',
  value: 'newsletter',
  accountId: null,
  createdAt: T0,
};

const folder: In<typeof c.Folder> = {
  id: FOLDER,
  name: 'Newsletters',
  colorIndex: 4,
  skipInbox: true,
  position: 0,
  unreadCount: 5,
  totalCount: 41,
  rules: [folderRuleSender, folderRuleTopic],
  createdAt: T3,
  updatedAt: T0,
};

const folderEmpty: In<typeof c.Folder> = {
  id: FOLDER_2,
  name: 'Receipts',
  colorIndex: 0,
  skipInbox: false,
  position: 1,
  unreadCount: 0,
  totalCount: 0,
  rules: [],
  createdAt: T0,
  updatedAt: T0,
};

const conversation: In<typeof c.ConversationSummary> = {
  id: CONVERSATION,
  accountId: ACCOUNT,
  subject: 'Quarterly planning notes',
  snippet: 'Here are the notes from this morning, with the open questions at the end.',
  participants: [alice, bob],
  lastMessageAt: T1,
  messageCount: 3,
  unreadCount: 1,
  draftCount: 0,
  hasAttachments: true,
  starred: false,
  pinned: true,
  priority: 'high',
  snoozedUntil: null,
  folderId: FOLDER,
  roles: ['inbox', 'important'],
  mailboxIds: [MAILBOX_INBOX],
  pending: false,
  failed: false,
};

const conversationSnoozed: In<typeof c.ConversationSummary> = {
  ...conversation,
  id: CONVERSATION_2,
  subject: '',
  snippet: '',
  participants: [carol],
  messageCount: 1,
  unreadCount: 0,
  hasAttachments: false,
  pinned: false,
  priority: 'normal',
  snoozedUntil: T2,
  folderId: null,
  roles: [],
  mailboxIds: [],
  pending: true,
  failed: true,
};

const attachment: In<typeof c.AttachmentMeta> = {
  id: ATTACHMENT,
  messageId: MESSAGE,
  filename: 'agenda.pdf',
  mimeType: 'application/pdf',
  sizeBytes: 48213,
  inline: false,
  preview: 'pdf',
};

const message: In<typeof c.MessageSummary> = {
  id: MESSAGE,
  accountId: ACCOUNT,
  conversationId: CONVERSATION,
  from: alice,
  to: [bob],
  cc: [carol],
  bcc: [],
  replyTo: [alice],
  deliveredTo: 'alice+lists@example.com',
  subject: 'Quarterly planning notes',
  snippet: 'Here are the notes from this morning.',
  sentAt: T0,
  receivedAt: T1,
  unread: true,
  starred: false,
  answered: false,
  isDraft: false,
  hasAttachments: true,
  sizeBytes: 61234,
  mailboxIds: [MAILBOX_INBOX],
  attachments: [attachment],
  bodyState: 'ready',
  topic: 'newsletter',
};

const messageSparse: In<typeof c.MessageSummary> = {
  ...message,
  id: MESSAGE_2,
  from: null,
  to: [],
  cc: [],
  replyTo: [],
  deliveredTo: null,
  subject: '',
  snippet: '',
  sentAt: null,
  unread: false,
  answered: true,
  hasAttachments: false,
  attachments: [],
  topic: null,
  bodyState: 'too_large',
};

const draftContent: In<typeof c.DraftContent> = {
  identityId: IDENTITY,
  to: [bob],
  cc: [],
  bcc: [carol],
  subject: 'Re: Quarterly planning notes',
  bodyText: 'Thanks, see my comments inline.',
  bodyHtml: '<p>Thanks, see my comments inline.</p>',
};

const draftAttachment: In<typeof c.DraftAttachment> = {
  id: ATTACHMENT,
  filename: 'comments.txt',
  mimeType: 'text/plain',
  sizeBytes: 512,
};

const draft: In<typeof c.Draft> = {
  ...draftContent,
  id: DRAFT,
  accountId: ACCOUNT,
  kind: 'reply',
  inReplyToMessageId: MESSAGE,
  conversationId: CONVERSATION,
  revision: 3,
  attachments: [draftAttachment],
  updatedAt: T1,
  syncState: 'synced',
  syncConflict: false,
};

const draftNew: In<typeof c.Draft> = {
  ...draftContent,
  to: [],
  bcc: [],
  subject: '',
  bodyText: '',
  bodyHtml: null,
  id: DRAFT,
  accountId: ACCOUNT,
  kind: 'new',
  inReplyToMessageId: null,
  conversationId: null,
  revision: 1,
  attachments: [],
  updatedAt: T0,
  syncState: 'local',
  syncConflict: false,
};

const outboxItem: In<typeof c.OutboxItem> = {
  id: OUTBOX,
  accountId: ACCOUNT,
  draftId: DRAFT,
  status: 'undo_window',
  subject: 'Re: Quarterly planning notes',
  recipientCount: 2,
  sendAt: T1,
  createdAt: T0,
  updatedAt: T0,
  errorCategory: null,
  errorMessage: null,
  actions: [],
};

const outboxFailed: In<typeof c.OutboxItem> = {
  ...outboxItem,
  status: 'unknown',
  errorCategory: 'ambiguous',
  errorMessage: 'The connection closed after the message was handed over.',
  actions: ['mark_sent', 'restore_draft'],
};

const outboxHeld: In<typeof c.OutboxItem> = {
  ...outboxItem,
  draftId: null,
  status: 'failed',
  errorCategory: 'permanent',
  errorMessage: 'The scheduled time passed while the server was offline.',
  actions: ['send_now', 'restore_draft'],
};

const preferencesCustom: In<typeof c.Preferences> = {
  theme: 'oled',
  density: 'compact',
  accent: 'teal',
  timezone: 'Europe/Paris',
  undoSendSeconds: 30,
  remoteImages: 'never',
  markReadOnOpen: false,
  afterTriage: 'list',
  snooze: { morningHour: 7, eveningHour: 19, weekendDay: 0, weekStartDay: 0 },
  notifications: { enabled: true, showSender: true, quietHours: { start: 22, end: 7 } },
  updateChecks: true,
};

const imapEndpoint: In<typeof c.ServerEndpoint> = {
  host: 'imap.example.com',
  port: 993,
  security: 'tls',
};
const smtpEndpoint: In<typeof c.ServerEndpoint> = {
  host: 'smtp.example.com',
  port: 587,
  security: 'starttls',
};
const passwordAuth: In<typeof c.PasswordAuth> = {
  type: 'password',
  username: 'alice@example.com',
  password: 'synthetic-app-password',
};

/** Separate SMTP user name and a derived IMAP user name with its one fallback (iCloud-style). */
const passwordAuthDerived: In<typeof c.PasswordAuth> = {
  type: 'password',
  username: 'alice',
  smtpUsername: 'alice@example.com',
  imapUsernameFallback: 'alice@example.com',
  password: 'synthetic-app-password',
};

const imapSettingsFull: In<typeof c.ImapSmtpSettings> = {
  imap: { host: 'mail.home.test', port: 1993, security: 'tls' },
  smtp: { host: 'mail.home.test', port: 1465, security: 'tls' },
  auth: passwordAuth,
  allowPrivateNetwork: true,
  extraCaPem:
    '-----BEGIN CERTIFICATE-----\nU3ludGhldGljIHRlc3QgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n',
};

const presetImap: In<typeof c.ProviderPreset> = {
  id: 'example-mail',
  name: 'Example Mail',
  provider: 'imap-smtp',
  status: 'fixture-tested',
  domains: ['example.com', 'example.org'],
  imap: imapEndpoint,
  smtp: smtpEndpoint,
  authMethods: ['app-password', 'password'],
  helpUrl: 'https://help.example.com/app-passwords',
  notes: ['Requires an app-specific password.'],
  automaticSentCopy: false,
};

const presetOauth: In<typeof c.ProviderPreset> = {
  id: 'example-oauth',
  name: 'Example OAuth Mail',
  provider: 'gmail',
  status: 'planned',
  domains: [],
  imap: null,
  smtp: null,
  authMethods: ['oauth2'],
  helpUrl: null,
  notes: [],
  automaticSentCopy: true,
};

const sessionInfo: In<typeof c.SessionInfo> = {
  sessionId: SESSION,
  deviceName: 'Studio desktop',
  kind: 'desktop',
  csrfToken: 'synthetic-csrf-token-0123456789abcdef',
  expiresAt: T2,
  serverVersion: '0.1.0',
  apiVersion: '1',
  mode: 'desktop-host',
  demo: false,
};

const passkey: In<typeof c.Passkey> = {
  id: 'cred-3f1a9c',
  name: 'Laptop passkey',
  createdAt: T3,
  lastUsedAt: T1,
};

const PUSH_SUB = '01JK3V7Q9ZPUSH000000000001';
/** The public key of the RFC 8291 example (synthetic). */
const VAPID_PUBLIC =
  'BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8';

const pushPreferencesCustom: In<typeof c.PushPreferences> = {
  enabled: true,
  includeCount: true,
  quietHours: { start: 22, end: 7 },
  mutedAccountIds: [ACCOUNT_2],
};

const pushDevice: In<typeof c.PushDevice> = {
  id: PUSH_SUB,
  service: 'apple',
  sessionId: SESSION,
  deviceName: 'Safari on iPhone',
  current: true,
  createdAt: T0,
  lastSuccessAt: null,
  lastFailureAt: null,
};

const deviceSession: In<typeof c.DeviceSession> = {
  id: SESSION,
  deviceName: 'Phone browser',
  kind: 'browser',
  createdAt: T3,
  lastSeenAt: T1,
  expiresAt: T2,
  current: true,
};

const mailbox: In<typeof c.Mailbox> = {
  id: MAILBOX_PROJECTS,
  accountId: ACCOUNT,
  kind: 'folder',
  role: null,
  name: 'Projects',
  path: ['Work', 'Projects'],
  parentId: MAILBOX_PARENT,
  selectable: true,
  unreadCount: 4,
  totalCount: 120,
};

const mailboxInbox: In<typeof c.Mailbox> = {
  id: MAILBOX_INBOX,
  accountId: ACCOUNT,
  kind: 'label',
  role: 'inbox',
  name: 'INBOX',
  path: ['INBOX'],
  parentId: null,
  selectable: true,
  unreadCount: 12,
  totalCount: 3400,
};

const searchPage: In<typeof c.SearchPage> = {
  items: [conversation],
  nextCursor: CURSOR,
  interpreted: {
    text: 'planning',
    filters: [
      { key: 'from', value: 'alice@example.com' },
      { key: 'is', value: 'unread' },
    ],
    warnings: ['Ignored unknown filter "label:".'],
  },
  coverage: { complete: false, oldestIndexedAt: T3 },
};

/* ----------------------------------------------------------------- examples */

export const examples: Record<string, ExampleGroup> = {
  // ids
  AccountId: group(c.AccountId, { name: 'ulid', value: ACCOUNT }),
  IdentityId: group(c.IdentityId, { name: 'ulid', value: IDENTITY }),
  MailboxId: group(c.MailboxId, { name: 'ulid', value: MAILBOX_INBOX }),
  ConversationId: group(c.ConversationId, { name: 'ulid', value: CONVERSATION }),
  MessageId: group(c.MessageId, { name: 'ulid', value: MESSAGE }),
  AttachmentId: group(c.AttachmentId, { name: 'ulid', value: ATTACHMENT }),
  DraftId: group(c.DraftId, { name: 'ulid', value: DRAFT }),
  OutboxId: group(c.OutboxId, { name: 'ulid', value: OUTBOX }),
  OperationId: group(c.OperationId, { name: 'client key', value: OPERATION }),
  SessionId: group(c.SessionId, { name: 'ulid', value: SESSION }, { name: 'one char', value: 'a' }),
  Instant: group(
    c.Instant,
    { name: 'milliseconds', value: T1 },
    { name: 'epoch', value: '1970-01-01T00:00:00.000Z' },
    { name: 'leap day', value: '2024-02-29T12:00:00.000Z' },
  ),
  Cursor: group(c.Cursor, { name: 'opaque', value: CURSOR }),

  // errors
  ApiErrorCode: group(c.ApiErrorCode, { name: 'one', value: 'precondition_failed' }),
  ErrorCategory: group(c.ErrorCategory, { name: 'one', value: 'invalid_cursor' }),
  ApiError: group(
    c.ApiError,
    {
      name: 'validation',
      value: {
        error: {
          code: 'validation_failed',
          message: 'The request is invalid.',
          requestId: 'req-01JK3V7Q9Z',
          details: [{ path: 'settings.imap.port', message: 'must be between 1 and 65535' }],
          retryAfterSeconds: 0,
        },
      },
    },
    {
      name: 'minimal',
      value: { error: { code: 'not_found', message: 'Not found.', requestId: 'req-2' } },
    },
  ),

  // capabilities
  ProviderKind: group(c.ProviderKind, { name: 'one', value: 'imap-smtp' }),
  ProviderCapabilities: group(
    c.ProviderCapabilities,
    { name: 'labels', value: labelsCaps },
    { name: 'folders', value: foldersCaps },
  ),
  SupportStatus: group(c.SupportStatus, { name: 'one', value: 'live-tested' }),
  TransportSecurity: group(c.TransportSecurity, { name: 'one', value: 'starttls' }),
  ServerEndpoint: group(c.ServerEndpoint, { name: 'imap', value: imapEndpoint }),
  AuthMethod: group(c.AuthMethod, { name: 'one', value: 'oauth2' }),
  ProviderPreset: group(
    c.ProviderPreset,
    { name: 'imap', value: presetImap },
    { name: 'oauth', value: presetOauth },
  ),
  TlsInfo: group(
    c.TlsInfo,
    { name: 'hybrid', value: tlsHybrid },
    { name: 'unknown group', value: tlsUnknownGroup },
  ),

  // domain
  EmailAddress: group(
    c.EmailAddress,
    { name: 'named', value: alice },
    { name: 'unnamed', value: bob },
  ),
  SyncPhase: group(c.SyncPhase, { name: 'one', value: 'auth_required' }),
  SyncState: group(
    c.SyncState,
    { name: 'healthy', value: syncHealthy },
    { name: 'fresh', value: syncFresh },
    { name: 'initial', value: syncInitial },
  ),
  Identity: group(
    c.Identity,
    { name: 'signed', value: identity },
    {
      name: 'unsigned',
      value: { ...identity, isDefault: false, providerConfirmed: false, signatureText: null },
    },
  ),
  Account: group(
    c.Account,
    { name: 'gmail', value: account },
    {
      name: 'imap',
      value: {
        ...account,
        id: ACCOUNT_2,
        provider: 'imap-smtp',
        presetId: 'example-mail',
        displayName: 'Work',
        emailAddress: 'alice@example.org',
        colorIndex: 7,
        capabilities: foldersCaps,
        identities: [],
        sync: syncInitial,
      },
    },
  ),
  MailboxRole: group(c.MailboxRole, { name: 'one', value: 'junk' }),
  Mailbox: group(
    c.Mailbox,
    { name: 'folder', value: mailbox },
    { name: 'inbox', value: mailboxInbox },
  ),
  Priority: group(c.Priority, { name: 'one', value: 'low' }),
  ConversationSummary: group(
    c.ConversationSummary,
    { name: 'pinned', value: conversation },
    { name: 'snoozed', value: conversationSnoozed },
  ),
  AttachmentMeta: group(c.AttachmentMeta, { name: 'pdf', value: attachment }),
  BodyState: group(c.BodyState, { name: 'one', value: 'pending' }),
  MessageSummary: group(
    c.MessageSummary,
    { name: 'full', value: message },
    { name: 'sparse', value: messageSparse },
  ),
  ConversationDetail: group(c.ConversationDetail, {
    name: 'thread',
    value: { conversation, messages: [message, messageSparse] },
  }),
  MessageBody: group(
    c.MessageBody,
    {
      name: 'html',
      value: {
        messageId: MESSAGE,
        html: '<p>Here are the notes.</p>',
        text: 'Here are the notes.',
        blockedRemoteImages: 2,
        remoteImagesLoaded: false,
        truncated: false,
        notice: null,
      },
    },
    {
      name: 'empty',
      value: {
        messageId: MESSAGE_2,
        html: null,
        text: null,
        blockedRemoteImages: 0,
        remoteImagesLoaded: true,
        truncated: true,
        notice: null,
      },
    },
    {
      name: 'too expensive',
      value: {
        messageId: MESSAGE_2,
        html: null,
        text: 'Plain-text fallback.',
        blockedRemoteImages: 0,
        remoteImagesLoaded: false,
        truncated: false,
        notice: 'too_expensive',
      },
    },
  ),
  DraftKind: group(c.DraftKind, { name: 'one', value: 'reply_all' }),
  DraftAttachment: group(c.DraftAttachment, { name: 'text', value: draftAttachment }),
  DraftContent: group(
    c.DraftContent,
    { name: 'rich', value: draftContent },
    { name: 'plain', value: { ...draftContent, bodyHtml: null } },
  ),
  Draft: group(c.Draft, { name: 'reply', value: draft }, { name: 'new', value: draftNew }),
  OutboxStatus: group(c.OutboxStatus, { name: 'one', value: 'scheduled' }),
  OutboxAction: group(c.OutboxAction, { name: 'one', value: 'restore_draft' }),
  OutboxItem: group(
    c.OutboxItem,
    { name: 'undo window', value: outboxItem },
    { name: 'unknown', value: outboxFailed },
    { name: 'held', value: outboxHeld },
  ),
  Preferences: group(
    c.Preferences,
    { name: 'defaults', value: c.DEFAULT_PREFERENCES },
    { name: 'custom', value: preferencesCustom },
  ),

  // api: auth
  ServerMode: group(c.ServerMode, { name: 'one', value: 'headless' }),
  SessionInfo: group(c.SessionInfo, { name: 'desktop', value: sessionInfo }),
  DesktopExchangeRequest: group(c.DesktopExchangeRequest, {
    name: 'exchange',
    value: {
      bootstrapSecret: 'c3ludGhldGljLWJvb3RzdHJhcC1zZWNyZXQtMDEyMzQ1Njc4OQ',
      deviceName: 'Studio desktop',
    },
  }),
  DeviceSession: group(c.DeviceSession, { name: 'browser', value: deviceSession }),
  ServerMeta: group(c.ServerMeta, {
    name: 'needs owner',
    value: {
      product: 'offtray',
      apiVersion: '1',
      serverVersion: '0.1.0',
      mode: 'headless',
      setup: 'needs_owner',
      auth: {
        passkeys: false,
        passkeysAvailable: false,
        enrollmentCode: true,
        recoveryCode: false,
      },
    },
  }),
  EnrollRequest: group(c.EnrollRequest, {
    name: 'pairing',
    value: { code: 'K7QF-2M9X-TD4P', deviceName: 'Phone browser' },
  }),
  PairingCode: group(c.PairingCode, {
    name: 'fresh',
    value: { code: 'K7QF-2M9X-TD4P', expiresAt: T2 },
  }),
  Passkey: group(
    c.Passkey,
    { name: 'used', value: passkey },
    { name: 'unused', value: { ...passkey, name: '', lastUsedAt: null } },
  ),
  PasskeyChallenge: group(c.PasskeyChallenge, {
    name: 'registration',
    value: {
      challengeId: 'chal-01JK3V7Q9Z',
      options: {
        challenge: 'c3ludGhldGljLWNoYWxsZW5nZQ',
        rp: { id: 'mail.example.com', name: 'Offtray' },
        timeout: 60000,
        userVerification: 'required',
      },
    },
  }),
  PasskeyRegistration: group(c.PasskeyRegistration, {
    name: 'rotated',
    value: { passkey, session: sessionInfo },
  }),
  PasskeyRegisterVerify: group(c.PasskeyRegisterVerify, {
    name: 'credential',
    value: {
      challengeId: 'chal-01JK3V7Q9Z',
      name: 'Laptop passkey',
      credential: { id: 'cred-3f1a9c', type: 'public-key', response: { clientDataJSON: 'e30' } },
    },
  }),
  PasskeyLoginVerify: group(c.PasskeyLoginVerify, {
    name: 'assertion',
    value: {
      challengeId: 'chal-01JK3V7Q9Z',
      deviceName: 'Laptop browser',
      credential: { id: 'cred-3f1a9c', type: 'public-key', response: { signature: 'c2ln' } },
    },
  }),
  RecoveryStatus: group(
    c.RecoveryStatus,
    { name: 'generated', value: { remaining: 8, generatedAt: T3 } },
    { name: 'never', value: { remaining: 0, generatedAt: null } },
  ),
  RecoveryCodes: group(c.RecoveryCodes, {
    name: 'fresh',
    value: { codes: ['SYN1-TEST-AAAA', 'SYN2-TEST-BBBB'], generatedAt: T0 },
  }),
  RecoverySignIn: group(c.RecoverySignIn, {
    name: 'code',
    value: { code: 'SYN1-TEST-AAAA', deviceName: 'Spare laptop' },
  }),
  HostConfig: group(
    c.HostConfig,
    {
      name: 'remote',
      value: {
        origins: ['https://mail.example.com'],
        relyingPartyId: 'mail.example.com',
        listen: { loopbackOnly: false, port: 8443, tls: 'builtin' },
      },
    },
    {
      name: 'loopback',
      value: {
        origins: [],
        relyingPartyId: null,
        listen: { loopbackOnly: true, port: 47615, tls: 'none' },
      },
    },
  ),
  UpdateHostConfig: group(
    c.UpdateHostConfig,
    {
      name: 'remote',
      value: { origins: ['https://mail.example.com'], relyingPartyId: 'mail.example.com' },
    },
    { name: 'clear', value: { origins: [], relyingPartyId: null } },
  ),
  Health: group(c.Health, { name: 'ok', value: { status: 'ok' } }),
  ServerStatus: group(c.ServerStatus, {
    name: 'running',
    value: {
      serverVersion: '0.1.0',
      apiVersion: '1',
      mode: 'desktop-host',
      demo: true,
      startedAt: T0,
      storage: { encrypted: true, cipher: 'sqlcipher-4-aes-256', schemaVersion: 3 },
      accounts: [{ accountId: ACCOUNT, phase: 'idle', pendingMutations: 0 }],
      outboxPending: 1,
    },
  }),

  // api: accounts
  PasswordAuth: group(
    c.PasswordAuth,
    { name: 'app password', value: passwordAuth },
    { name: 'separate smtp user name', value: passwordAuthDerived },
    {
      name: 'explicit smtp user name only',
      value: { ...passwordAuth, username: 'alice', smtpUsername: 'alice@example.com' },
    },
  ),
  ImapSmtpSettings: group(
    c.ImapSmtpSettings,
    { name: 'private server', value: imapSettingsFull },
    {
      name: 'minimal',
      value: { imap: imapEndpoint, smtp: smtpEndpoint, auth: passwordAuth },
      canonical: {
        imap: imapEndpoint,
        smtp: smtpEndpoint,
        auth: passwordAuth,
        allowPrivateNetwork: false,
      },
    },
    {
      name: 'separate smtp user name',
      value: { imap: imapEndpoint, smtp: smtpEndpoint, auth: passwordAuthDerived },
      canonical: {
        imap: imapEndpoint,
        smtp: smtpEndpoint,
        auth: passwordAuthDerived,
        allowPrivateNetwork: false,
      },
    },
  ),
  CreateAccountRequest: group(
    c.CreateAccountRequest,
    {
      name: 'mock minimal',
      value: { provider: 'mock' },
      canonical: { provider: 'mock', dataset: 'demo' },
    },
    { name: 'mock full', value: { provider: 'mock', displayName: 'Demo', dataset: 'large' } },
    {
      name: 'imap with preset',
      value: {
        provider: 'imap-smtp',
        presetId: 'example-mail',
        displayName: 'Work',
        emailAddress: 'alice@example.org',
        settings: {
          imap: imapEndpoint,
          smtp: smtpEndpoint,
          auth: passwordAuth,
          allowPrivateNetwork: false,
        },
      },
    },
    {
      name: 'imap custom',
      value: {
        provider: 'imap-smtp',
        presetId: null,
        displayName: 'Home server',
        emailAddress: 'a@home.test',
        settings: imapSettingsFull,
      },
    },
    { name: 'gmail minimal', value: { provider: 'gmail', authorizationId: 'auth-01JK3V7Q9Z' } },
    {
      name: 'gmail named',
      value: { provider: 'gmail', authorizationId: 'auth-01JK3V7Q9Z', displayName: 'Personal' },
    },
    {
      name: 'microsoft',
      value: {
        provider: 'microsoft-graph',
        authorizationId: 'auth-01JK3V7Q9Z',
        displayName: 'Work',
      },
    },
  ),
  ReauthorizeAccountRequest: group(
    c.ReauthorizeAccountRequest,
    { name: 'imap new password', value: { provider: 'imap-smtp', password: 'synthetic-app-pass' } },
    {
      name: 'imap new password and smtp user name',
      value: {
        provider: 'imap-smtp',
        password: 'synthetic-app-pass',
        smtpUsername: 'alice@example.org',
      },
    },
    { name: 'gmail', value: { provider: 'gmail', authorizationId: 'auth-01JK3V7Q9Z' } },
    {
      name: 'microsoft',
      value: { provider: 'microsoft-graph', authorizationId: 'auth-01JK3V7Q9Z' },
    },
  ),
  AccountTestResult: group(
    c.AccountTestResult,
    {
      name: 'passed',
      value: {
        ok: true,
        steps: [
          { name: 'resolve', ok: true, errorCategory: null, message: null, tls: null },
          { name: 'imap_connect', ok: true, errorCategory: null, message: null, tls: tlsHybrid },
          { name: 'imap_auth', ok: true, errorCategory: null, message: null, tls: null },
          { name: 'imap_capabilities', ok: true, errorCategory: null, message: null, tls: null },
          {
            name: 'smtp_connect',
            ok: true,
            errorCategory: null,
            message: null,
            tls: tlsUnknownGroup,
          },
          { name: 'smtp_auth', ok: true, errorCategory: null, message: null, tls: null },
        ],
        capabilities: foldersCaps,
      },
    },
    {
      name: 'auth failed',
      value: {
        ok: false,
        steps: [
          { name: 'resolve', ok: true, errorCategory: null, message: null, tls: null },
          {
            name: 'imap_auth',
            ok: false,
            errorCategory: 'auth',
            message: 'The server rejected the username or password.',
            tls: null,
          },
        ],
        capabilities: null,
      },
    },
  ),
  ProviderCatalog: group(c.ProviderCatalog, {
    name: 'two presets',
    value: { presets: [presetImap, presetOauth] },
  }),

  // api: conversations
  ViewId: group(c.ViewId, { name: 'one', value: 'snoozed' }),
  ConversationListQuery: group(
    c.ConversationListQuery,
    {
      name: 'filtered view',
      value: {
        view: 'inbox',
        accountId: ACCOUNT,
        unread: 'true',
        starred: 'false',
        hasAttachment: 'true',
        priority: 'high',
        after: T3,
        before: T2,
        cursor: CURSOR,
        limit: 25,
      },
    },
    {
      name: 'mailbox with string limit',
      value: { mailboxId: MAILBOX_PROJECTS, limit: '25' },
      canonical: { mailboxId: MAILBOX_PROJECTS, limit: 25 },
    },
    { name: 'default limit', value: { view: 'unread' }, canonical: { view: 'unread', limit: 50 } },
    {
      name: 'folder',
      value: { folderId: FOLDER, accountId: ACCOUNT, limit: 50 },
    },
  ),
  ConversationPage: group(
    c.ConversationPage,
    { name: 'more', value: { items: [conversation, conversationSnoozed], nextCursor: CURSOR } },
    { name: 'last', value: { items: [], nextCursor: null } },
  ),
  ViewCounts: group(c.ViewCounts, {
    name: 'counts',
    value: {
      unified: { inbox: 12, unread: 30, priority: 2 },
      accounts: { [ACCOUNT]: 9, [ACCOUNT_2]: 3 },
      totals: { drafts: 1, snoozed: 4, scheduled: 0, pinned: 2 },
      folders: { [FOLDER]: 5, [FOLDER_2]: 0 },
    },
  }),
  MessageBodyQuery: group(
    c.MessageBodyQuery,
    { name: 'default', value: {} },
    { name: 'load images', value: { remoteImages: 'true' } },
  ),
  RawHeaders: group(c.RawHeaders, {
    name: 'headers',
    value: {
      messageId: MESSAGE,
      headers:
        'From: Alice Example <alice@example.com>\r\nTo: bob@example.org\r\nSubject: Quarterly planning notes\r\nMessage-ID: <synthetic-1@example.com>\r\n',
    },
  }),

  // api: actions
  ActionType: group(c.ActionType, { name: 'one', value: 'set_priority' }),
  ActionRequest: group(
    c.ActionRequest,
    {
      name: 'done',
      value: {
        operationId: OPERATION,
        type: 'done',
        conversationIds: [CONVERSATION, CONVERSATION_2],
      },
      canonical: {
        operationId: OPERATION,
        type: 'done',
        conversationIds: [CONVERSATION, CONVERSATION_2],
        messageIds: [],
      },
    },
    {
      name: 'mark read',
      value: { operationId: OPERATION, type: 'mark_read', messageIds: [MESSAGE] },
      canonical: {
        operationId: OPERATION,
        type: 'mark_read',
        conversationIds: [],
        messageIds: [MESSAGE],
      },
    },
    {
      name: 'move',
      value: {
        operationId: OPERATION,
        type: 'move',
        conversationIds: [CONVERSATION],
        messageIds: [],
        mailboxId: MAILBOX_PROJECTS,
      },
    },
    {
      name: 'snooze',
      value: {
        operationId: OPERATION,
        type: 'snooze',
        conversationIds: [CONVERSATION],
        messageIds: [],
        snoozeUntil: T2,
      },
    },
    {
      name: 'priority',
      value: {
        operationId: OPERATION,
        type: 'set_priority',
        conversationIds: [CONVERSATION],
        messageIds: [MESSAGE],
        priority: 'low',
      },
    },
    {
      name: 'file in folder',
      value: {
        operationId: OPERATION,
        type: 'set_folder',
        conversationIds: [CONVERSATION],
        messageIds: [],
        folderId: FOLDER,
      },
    },
    {
      name: 'take out of folder',
      value: {
        operationId: OPERATION,
        type: 'set_folder',
        conversationIds: [CONVERSATION],
        messageIds: [],
        folderId: null,
      },
    },
  ),
  ActionResult: group(
    c.ActionResult,
    {
      name: 'queued',
      value: {
        operationId: OPERATION,
        status: 'queued',
        affectedConversationIds: [CONVERSATION],
        undoable: true,
        failures: [],
      },
    },
    {
      name: 'partial',
      value: {
        operationId: OPERATION,
        status: 'partially_failed',
        affectedConversationIds: [CONVERSATION],
        undoable: false,
        failures: [
          { id: CONVERSATION_2, category: 'unsupported', message: 'This account has no archive.' },
        ],
      },
    },
  ),

  // api: drafts
  CreateDraftRequest: group(
    c.CreateDraftRequest,
    { name: 'new prefilled', value: { accountId: ACCOUNT, kind: 'new' } },
    {
      name: 'reply with content',
      value: {
        accountId: ACCOUNT,
        kind: 'reply',
        inReplyToMessageId: MESSAGE,
        content: draftContent,
      },
    },
    {
      name: 'forward partial',
      value: {
        accountId: ACCOUNT,
        kind: 'forward',
        inReplyToMessageId: MESSAGE,
        content: { subject: 'Fwd: Quarterly planning notes', bodyHtml: null },
      },
    },
    { name: 'empty content', value: { accountId: ACCOUNT, kind: 'new', content: {} } },
  ),
  UpdateDraftRequest: group(c.UpdateDraftRequest, {
    name: 'edit',
    value: { expectedRevision: 3, content: draftContent },
  }),
  DraftList: group(c.DraftList, { name: 'two', value: { items: [draft, draftNew] } }),
  SendDraftRequest: group(
    c.SendDraftRequest,
    {
      name: 'default',
      value: { idempotencyKey: OPERATION, expectedRevision: 3 },
      canonical: { idempotencyKey: OPERATION, expectedRevision: 3, sendAt: null },
    },
    {
      name: 'explicit now',
      value: { idempotencyKey: OPERATION, expectedRevision: 3, sendAt: null },
    },
    { name: 'scheduled', value: { idempotencyKey: OPERATION, expectedRevision: 1, sendAt: T2 } },
  ),
  OutboxList: group(c.OutboxList, { name: 'two', value: { items: [outboxItem, outboxFailed] } }),
  ResolveOutboxRequest: group(c.ResolveOutboxRequest, {
    name: 'mark sent',
    value: { action: 'mark_sent' },
  }),

  // api: search and recipients
  SearchQuery: group(
    c.SearchQuery,
    {
      name: 'full',
      value: {
        q: 'from:alice@example.com planning',
        accountId: ACCOUNT,
        cursor: CURSOR,
        limit: 10,
      },
    },
    { name: 'minimal', value: { q: 'planning' }, canonical: { q: 'planning', limit: 30 } },
  ),
  SearchPage: group(
    c.SearchPage,
    { name: 'partial coverage', value: searchPage },
    {
      name: 'complete',
      value: {
        items: [],
        nextCursor: null,
        interpreted: { text: '', filters: [], warnings: [] },
        coverage: { complete: true, oldestIndexedAt: null },
      },
    },
  ),
  RecipientSuggestQuery: group(
    c.RecipientSuggestQuery,
    { name: 'scoped', value: { q: 'ali', accountId: ACCOUNT, limit: 5 } },
    { name: 'minimal', value: { q: 'b' }, canonical: { q: 'b', limit: 8 } },
  ),
  RecipientSuggestions: group(c.RecipientSuggestions, {
    name: 'two',
    value: { items: [alice, bob] },
  }),

  // api: oauth
  StartOAuthRequest: group(
    c.StartOAuthRequest,
    {
      name: 'with secret',
      value: {
        provider: 'gmail',
        clientId: 'synthetic-client-id.apps.example.com',
        clientSecret: 'synthetic-client-secret',
      },
    },
    { name: 'public client', value: { provider: 'gmail', clientId: 'synthetic-client-id' } },
    {
      name: 'microsoft tenant',
      value: {
        provider: 'microsoft-graph',
        clientId: '00000000-0000-4000-8000-00000000c1d0',
        tenant: 'consumers',
      },
    },
  ),
  MicrosoftTenant: group(
    c.MicrosoftTenant,
    { name: 'any account', value: 'common' },
    { name: 'tenant id', value: '00000000-0000-4000-8000-0000000000aa' },
    { name: 'tenant domain', value: 'contoso.example.com' },
  ),
  MicrosoftAccountRequest: group(
    c.MicrosoftAccountRequest,
    { name: 'minimal', value: { provider: 'microsoft-graph', authorizationId: 'auth-01JK3V7Q9Z' } },
    {
      name: 'named',
      value: {
        provider: 'microsoft-graph',
        authorizationId: 'auth-01JK3V7Q9Z',
        displayName: 'Work',
      },
    },
  ),
  OAuthRedirect: group(c.OAuthRedirect, {
    name: 'loopback',
    value: { redirectUri: 'http://127.0.0.1:47615/api/v1/oauth/callback' },
  }),
  OAuthAuthorization: group(
    c.OAuthAuthorization,
    {
      name: 'pending',
      value: {
        authorizationId: 'auth-01JK3V7Q9Z',
        authorizationUrl: 'https://accounts.example.com/o/oauth2/auth?client_id=synthetic',
        redirectUri: 'http://127.0.0.1:47615/api/v1/oauth/callback',
        status: 'pending',
        emailAddress: null,
        message: null,
      },
    },
    {
      name: 'complete',
      value: {
        authorizationId: 'auth-01JK3V7Q9Z',
        authorizationUrl: null,
        redirectUri: 'http://127.0.0.1:47615/api/v1/oauth/callback',
        status: 'complete',
        emailAddress: 'alice@example.com',
        message: 'Authorized.',
      },
    },
  ),

  // events
  ServerEvent: group(
    c.ServerEvent,
    { name: 'hello', value: { type: 'hello', serverVersion: '0.1.0', apiVersion: '1' } },
    { name: 'sync', value: { type: 'sync', accountId: ACCOUNT, sync: syncHealthy } },
    {
      name: 'changed scoped',
      value: {
        type: 'changed',
        scope: 'conversations',
        accountId: ACCOUNT,
        conversationIds: [CONVERSATION],
      },
    },
    {
      name: 'changed global',
      value: { type: 'changed', scope: 'preferences', accountId: null, conversationIds: null },
    },
    {
      name: 'folders changed',
      value: { type: 'changed', scope: 'folders', accountId: null, conversationIds: null },
    },
    { name: 'new mail', value: { type: 'new_mail', accountId: ACCOUNT, count: 3 } },
    { name: 'outbox', value: { type: 'outbox', item: outboxItem } },
    { name: 'session ended', value: { type: 'session_ended' } },
  ),

  // ai
  AiSettings: group(
    c.AiSettings,
    { name: 'default off', value: c.DEFAULT_AI_SETTINGS },
    {
      name: 'enabled',
      value: { enabled: true, endpoint: 'http://[::1]:11434', model: 'synthetic-model:8b' },
    },
  ),
  AiModel: group(
    c.AiModel,
    {
      name: 'described',
      value: {
        name: 'synthetic-model:8b',
        sizeBytes: 4920753328,
        parameterSize: '8B',
        family: 'synthetic',
      },
    },
    {
      name: 'bare',
      value: { name: 'other-model:latest', sizeBytes: null, parameterSize: null, family: null },
    },
  ),
  AiModelList: group(
    c.AiModelList,
    {
      name: 'one',
      value: {
        items: [{ name: 'synthetic-model:8b', sizeBytes: 1024, parameterSize: '8B', family: null }],
      },
    },
    { name: 'none', value: { items: [] } },
  ),
  AiTask: group(c.AiTask, { name: 'summarize', value: 'summarize' }),
  AiTaskRequest: group(
    c.AiTaskRequest,
    {
      name: 'summary',
      value: { taskId: OPERATION, task: 'summarize', conversationId: CONVERSATION },
    },
    {
      name: 'folder',
      value: { taskId: OPERATION, task: 'suggest_folder', conversationId: CONVERSATION },
    },
  ),
  AiFolderSuggestion: group(c.AiFolderSuggestion, {
    name: 'folder',
    value: { folderId: FOLDER, name: 'Newsletters' },
  }),
  AiActionItem: group(
    c.AiActionItem,
    { name: 'with due', value: { text: 'Send the revised floor plan', due: 'Friday noon' } },
    { name: 'no due', value: { text: 'Confirm the venue', due: null } },
  ),
  AiLabelSuggestion: group(c.AiLabelSuggestion, {
    name: 'nested',
    value: { mailboxId: MAILBOX_PROJECTS, name: 'Projects / Harbor' },
  }),
  AiTaskResult: group(
    c.AiTaskResult,
    {
      name: 'summary',
      value: {
        task: 'summarize',
        model: 'synthetic-model:8b',
        inputTruncated: false,
        summary: 'Alice asks for the revised floor plan before Friday.',
      },
    },
    {
      name: 'action items',
      value: {
        task: 'action_items',
        model: 'synthetic-model:8b',
        inputTruncated: true,
        items: [
          { text: 'Send the revised floor plan', due: 'Friday noon' },
          { text: 'Confirm the venue', due: null },
        ],
      },
    },
    {
      name: 'labels',
      value: {
        task: 'suggest_labels',
        model: 'synthetic-model:8b',
        inputTruncated: false,
        labels: [{ mailboxId: MAILBOX_PROJECTS, name: 'Projects / Harbor' }],
        dropped: 1,
      },
    },
    {
      name: 'reply',
      value: {
        task: 'draft_reply',
        model: 'synthetic-model:8b',
        inputTruncated: false,
        body: 'Hi Alice,\n\nThanks, I will send the plan by Friday.\n',
      },
    },
    {
      name: 'folder',
      value: {
        task: 'suggest_folder',
        model: 'synthetic-model:8b',
        inputTruncated: false,
        folder: { folderId: FOLDER, name: 'Newsletters' },
        dropped: 0,
      },
    },
    {
      name: 'no folder',
      value: {
        task: 'suggest_folder',
        model: 'synthetic-model:8b',
        inputTruncated: false,
        folder: null,
        dropped: 1,
      },
    },
  ),

  // app-only folders (ADR 0025)
  FolderId: group(c.FolderId, { name: 'ulid', value: FOLDER }),
  FolderRuleId: group(c.FolderRuleId, { name: 'ulid', value: FOLDER_RULE }),
  Topic: group(c.Topic, { name: 'one', value: 'mailing_list' }),
  FolderName: group(c.FolderName, { name: 'one', value: 'Receipts' }),
  FolderRuleKind: group(c.FolderRuleKind, { name: 'one', value: 'domain' }),
  FolderRule: group(
    c.FolderRule,
    { name: 'sender, one account', value: folderRuleSender },
    { name: 'topic, every account', value: folderRuleTopic },
  ),
  Folder: group(
    c.Folder,
    { name: 'with rules', value: folder },
    { name: 'empty', value: folderEmpty },
  ),
  FolderList: group(c.FolderList, { name: 'two', value: { items: [folder, folderEmpty] } }),
  CreateFolderRequest: group(
    c.CreateFolderRequest,
    {
      name: 'default colour',
      value: { name: 'Receipts', skipInbox: false },
      canonical: { name: 'Receipts', colorIndex: 0, skipInbox: false },
    },
    { name: 'everything', value: { name: 'Newsletters', colorIndex: 4, skipInbox: true } },
  ),
  UpdateFolderRequest: group(
    c.UpdateFolderRequest,
    { name: 'rename', value: { name: 'Reading' } },
    { name: 'skip inbox', value: { skipInbox: true } },
    {
      name: 'everything',
      value: { name: 'Reading', colorIndex: 2, skipInbox: false, position: 0 },
    },
  ),
  CreateFolderRuleRequest: group(
    c.CreateFolderRuleRequest,
    {
      name: 'domain, default',
      value: { kind: 'domain', value: 'shop.example.com', accountId: null },
      canonical: {
        kind: 'domain',
        value: 'shop.example.com',
        accountId: null,
        applyToExisting: false,
      },
    },
    {
      name: 'sender, apply',
      value: {
        kind: 'sender',
        value: 'news@example.org',
        accountId: ACCOUNT,
        applyToExisting: true,
      },
    },
  ),
  CreateFolderRuleResult: group(c.CreateFolderRuleResult, {
    name: 'filed',
    value: { rule: folderRuleSender, filedConversations: 12 },
  }),
  // push notifications
  PushSubscriptionId: group(c.PushSubscriptionId, { name: 'ulid', value: PUSH_SUB }),
  PushServiceName: group(
    c.PushServiceName,
    { name: 'apple', value: 'apple' },
    { name: 'google', value: 'google' },
    { name: 'mozilla', value: 'mozilla' },
    { name: 'microsoft', value: 'microsoft' },
  ),
  PushQuietHours: group(
    c.PushQuietHours,
    { name: 'overnight', value: { start: 22, end: 7 } },
    { name: 'none', value: { start: 0, end: 0 } },
  ),
  PushPreferences: group(
    c.PushPreferences,
    { name: 'defaults', value: c.DEFAULT_PUSH_PREFERENCES },
    { name: 'custom', value: pushPreferencesCustom },
  ),
  PushSubscribeRequest: group(c.PushSubscribeRequest, {
    name: 'chrome',
    value: {
      endpoint: 'https://fcm.googleapis.com/fcm/send/synthetic-endpoint-token',
      keys: {
        p256dh:
          'BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4',
        auth: 'BTBZMqHH6r4Tts7J_aSIgg',
      },
    },
  }),
  PushDevice: group(
    c.PushDevice,
    { name: 'new', value: pushDevice },
    {
      name: 'delivered and failed',
      value: { ...pushDevice, current: false, lastSuccessAt: T1, lastFailureAt: T2 },
    },
  ),
  PushState: group(
    c.PushState,
    {
      name: 'never enabled',
      value: {
        vapidPublicKey: null,
        preferences: c.DEFAULT_PUSH_PREFERENCES,
        devices: [],
        maxDevices: 20,
      },
    },
    {
      name: 'one device',
      value: {
        vapidPublicKey: VAPID_PUBLIC,
        preferences: pushPreferencesCustom,
        devices: [pushDevice],
        maxDevices: 20,
      },
    },
  ),
  PushKey: group(c.PushKey, { name: 'key', value: { vapidPublicKey: VAPID_PUBLIC } }),
  PushTestOutcome: group(
    c.PushTestOutcome,
    { name: 'delivered', value: 'delivered' },
    { name: 'removed', value: 'removed' },
    { name: 'failed', value: 'failed' },
  ),
  PushTestResult: group(
    c.PushTestResult,
    { name: 'none', value: { results: [] } },
    { name: 'one', value: { results: [{ subscriptionId: PUSH_SUB, outcome: 'delivered' }] } },
  ),

  // inline route schemas (synthesized names)
  ListPasskeysResponse: group(defined(c.routes.listPasskeys.response), {
    name: 'two',
    value: { items: [passkey, { ...passkey, id: 'cred-77aa01', lastUsedAt: null }] },
  }),
  ListDevicesResponse: group(defined(c.routes.listDevices.response), {
    name: 'one',
    value: { items: [deviceSession] },
  }),
  UpdatePreferencesBody: group(
    defined(c.routes.updatePreferences.body),
    { name: 'empty', value: {} },
    { name: 'everything', value: preferencesCustom },
    {
      name: 'some fields',
      value: {
        theme: 'dark',
        notifications: { enabled: false, showSender: false, quietHours: null },
      },
    },
  ),
  ListAccountsResponse: group(defined(c.routes.listAccounts.response), {
    name: 'one',
    value: { items: [account] },
  }),
  UpdateAccountBody: group(
    defined(c.routes.updateAccount.body),
    { name: 'empty', value: {} },
    { name: 'everything', value: { displayName: 'Personal', colorIndex: 3, paused: true } },
  ),
  ListMailboxesQuery: group(
    defined(c.routes.listMailboxes.query),
    { name: 'all', value: {} },
    { name: 'one account', value: { accountId: ACCOUNT } },
  ),
  ListMailboxesResponse: group(defined(c.routes.listMailboxes.response), {
    name: 'two',
    value: { items: [mailboxInbox, mailbox] },
  }),
  OauthCallbackQuery: group(
    defined(c.routes.oauthCallback.query),
    { name: 'success', value: { state: 'synthetic-state', code: 'synthetic-code' } },
    { name: 'denied', value: { state: 'synthetic-state', error: 'access_denied' } },
    { name: 'empty', value: {} },
  ),
  GetAttachmentQuery: group(
    defined(c.routes.getAttachment.query),
    { name: 'download', value: {} },
    { name: 'inline', value: { inline: 'false' } },
  ),
  UpdatePushPreferencesBody: group(
    defined(c.routes.updatePushPreferences.body),
    { name: 'empty', value: {} },
    { name: 'everything', value: pushPreferencesCustom },
    { name: 'clear quiet hours', value: { quietHours: null } },
  ),
  ListDraftsQuery: group(
    defined(c.routes.listDrafts.query),
    { name: 'all', value: {} },
    { name: 'one account', value: { accountId: ACCOUNT_2 } },
  ),
};
