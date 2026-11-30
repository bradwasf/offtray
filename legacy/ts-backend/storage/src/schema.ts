/**
 * Migration 1: the initial schema. Timestamps are epoch milliseconds (INTEGER).
 * Application ids are ULIDs (TEXT). Every provider identifier is scoped to its
 * account by a UNIQUE (account_id, provider_key) constraint, and child rows
 * carry `account_id` with composite foreign keys so a row can never link to
 * another account's data.
 */

const ROLE_CHECK = `('inbox','archive','drafts','sent','trash','junk','all','starred','important')`;
const PLACEMENT_CHECK = `('inbox','archive','sent','drafts','trash','junk')`;

export const MIGRATION_1_BLOBS = `
CREATE TABLE IF NOT EXISTS blobs.blobs (
  id TEXT PRIMARY KEY,
  account_id TEXT,
  kind TEXT NOT NULL,
  size_bytes INTEGER NOT NULL DEFAULT 0,
  chunk_count INTEGER NOT NULL DEFAULT 0,
  sha256 TEXT,
  state TEXT NOT NULL CHECK (state IN ('writing','complete')),
  created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS blobs.blobs_account ON blobs (account_id);
CREATE INDEX IF NOT EXISTS blobs.blobs_state ON blobs (state, created_at);
CREATE TABLE IF NOT EXISTS blobs.blob_chunks (
  blob_id TEXT NOT NULL REFERENCES blobs (id) ON DELETE CASCADE,
  seq INTEGER NOT NULL,
  data BLOB NOT NULL,
  UNIQUE (blob_id, seq)
) STRICT;
`;

export const MIGRATION_1_MAIN = `
CREATE TABLE accounts (
  id TEXT PRIMARY KEY,
  provider TEXT NOT NULL CHECK (provider IN ('mock','imap-smtp','gmail','microsoft-graph')),
  preset_id TEXT,
  display_name TEXT NOT NULL,
  email_address TEXT NOT NULL,
  color_index INTEGER NOT NULL DEFAULT 0 CHECK (color_index BETWEEN 0 AND 7),
  config_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(config_json)),
  capabilities_json TEXT NOT NULL CHECK (json_valid(capabilities_json)),
  paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE identities (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  provider_key TEXT NOT NULL,
  name TEXT NOT NULL,
  address TEXT NOT NULL,
  is_default INTEGER NOT NULL DEFAULT 0,
  provider_confirmed INTEGER NOT NULL DEFAULT 0,
  signature_text TEXT,
  UNIQUE (account_id, provider_key)
) STRICT;

CREATE TABLE mailboxes (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  provider_key TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('folder','label')),
  role TEXT CHECK (role IN ${ROLE_CHECK}),
  name TEXT NOT NULL,
  path_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(path_json)),
  parent_key TEXT,
  selectable INTEGER NOT NULL DEFAULT 1,
  unread_count INTEGER NOT NULL DEFAULT 0,
  total_count INTEGER NOT NULL DEFAULT 0,
  UNIQUE (account_id, provider_key),
  UNIQUE (id, account_id)
) STRICT;
CREATE INDEX mailboxes_role ON mailboxes (account_id, role);

CREATE TABLE conversations (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  provider_thread_key TEXT,
  subject TEXT NOT NULL DEFAULT '',
  snippet TEXT NOT NULL DEFAULT '',
  participants_json TEXT NOT NULL DEFAULT '[]',
  last_message_at INTEGER NOT NULL DEFAULT 0,
  message_count INTEGER NOT NULL DEFAULT 0,
  unread_count INTEGER NOT NULL DEFAULT 0,
  draft_count INTEGER NOT NULL DEFAULT 0,
  has_attachments INTEGER NOT NULL DEFAULT 0,
  starred INTEGER NOT NULL DEFAULT 0,
  n_inbox INTEGER NOT NULL DEFAULT 0,
  n_archive INTEGER NOT NULL DEFAULT 0,
  n_sent INTEGER NOT NULL DEFAULT 0,
  n_drafts INTEGER NOT NULL DEFAULT 0,
  n_trash INTEGER NOT NULL DEFAULT 0,
  n_junk INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE (id, account_id)
) STRICT;
CREATE UNIQUE INDEX conversations_thread_key
  ON conversations (account_id, provider_thread_key) WHERE provider_thread_key IS NOT NULL;
CREATE INDEX conversations_order ON conversations (last_message_at, id);
CREATE INDEX conversations_account_order ON conversations (account_id, last_message_at, id);
CREATE INDEX conversations_inbox_order ON conversations (last_message_at, id) WHERE n_inbox > 0;
CREATE INDEX conversations_inbox_account_order
  ON conversations (account_id, last_message_at, id) WHERE n_inbox > 0;
CREATE INDEX conversations_unread ON conversations (account_id) WHERE unread_count > 0;

CREATE TABLE messages (
  pk INTEGER PRIMARY KEY,
  id TEXT NOT NULL UNIQUE,
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  conversation_id TEXT NOT NULL,
  provider_key TEXT NOT NULL,
  provider_thread_key TEXT,
  rfc_message_id TEXT,
  in_reply_to TEXT,
  references_json TEXT NOT NULL DEFAULT '[]',
  subject TEXT NOT NULL DEFAULT '',
  from_json TEXT,
  to_json TEXT NOT NULL DEFAULT '[]',
  cc_json TEXT NOT NULL DEFAULT '[]',
  bcc_json TEXT NOT NULL DEFAULT '[]',
  reply_to_json TEXT NOT NULL DEFAULT '[]',
  delivered_to TEXT,
  snippet TEXT NOT NULL DEFAULT '',
  sent_at INTEGER,
  received_at INTEGER NOT NULL,
  unread INTEGER NOT NULL DEFAULT 1 CHECK (unread IN (0,1)),
  starred INTEGER NOT NULL DEFAULT 0 CHECK (starred IN (0,1)),
  answered INTEGER NOT NULL DEFAULT 0 CHECK (answered IN (0,1)),
  is_draft INTEGER NOT NULL DEFAULT 0 CHECK (is_draft IN (0,1)),
  size_bytes INTEGER NOT NULL DEFAULT 0,
  has_attachments INTEGER NOT NULL DEFAULT 0 CHECK (has_attachments IN (0,1)),
  body_state TEXT NOT NULL DEFAULT 'pending' CHECK (body_state IN ('pending','ready','too_large','error')),
  body_indexed INTEGER NOT NULL DEFAULT 0,
  placement TEXT NOT NULL DEFAULT 'archive' CHECK (placement IN ${PLACEMENT_CHECK}),
  raw_blob_id TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE (account_id, provider_key),
  UNIQUE (id, account_id),
  FOREIGN KEY (conversation_id, account_id) REFERENCES conversations (id, account_id)
) STRICT;
CREATE INDEX messages_conversation ON messages (conversation_id, received_at);
CREATE INDEX messages_account_received ON messages (account_id, received_at);
CREATE INDEX messages_received ON messages (received_at);
CREATE INDEX messages_rfc_id ON messages (account_id, rfc_message_id) WHERE rfc_message_id IS NOT NULL;
CREATE INDEX messages_in_reply_to ON messages (account_id, in_reply_to) WHERE in_reply_to IS NOT NULL;
CREATE INDEX messages_unread ON messages (account_id) WHERE unread = 1;
CREATE INDEX messages_placement ON messages (account_id, placement, received_at);
CREATE INDEX messages_raw_blob ON messages (raw_blob_id) WHERE raw_blob_id IS NOT NULL;

CREATE TABLE message_mailboxes (
  message_id TEXT NOT NULL,
  mailbox_id TEXT NOT NULL,
  account_id TEXT NOT NULL,
  PRIMARY KEY (message_id, mailbox_id),
  FOREIGN KEY (message_id, account_id) REFERENCES messages (id, account_id) ON DELETE CASCADE,
  FOREIGN KEY (mailbox_id, account_id) REFERENCES mailboxes (id, account_id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX message_mailboxes_mailbox ON message_mailboxes (mailbox_id, message_id);

-- Mailbox counters are maintained by triggers so they can never drift from membership.
CREATE TRIGGER message_mailboxes_insert AFTER INSERT ON message_mailboxes BEGIN
  UPDATE mailboxes SET
    total_count = total_count + 1,
    unread_count = unread_count + coalesce((SELECT unread FROM messages WHERE id = NEW.message_id), 0)
  WHERE id = NEW.mailbox_id;
END;
CREATE TRIGGER message_mailboxes_delete AFTER DELETE ON message_mailboxes BEGIN
  UPDATE mailboxes SET
    total_count = total_count - 1,
    unread_count = unread_count - coalesce((SELECT unread FROM messages WHERE id = OLD.message_id), 0)
  WHERE id = OLD.mailbox_id;
END;
-- Remove memberships while the message row still exists so the counters see its unread flag.
CREATE TRIGGER messages_before_delete BEFORE DELETE ON messages BEGIN
  DELETE FROM message_mailboxes WHERE message_id = OLD.id;
END;
CREATE TRIGGER messages_unread_update AFTER UPDATE OF unread ON messages
WHEN OLD.unread <> NEW.unread BEGIN
  UPDATE mailboxes SET unread_count = unread_count + (NEW.unread - OLD.unread)
  WHERE id IN (SELECT mailbox_id FROM message_mailboxes WHERE message_id = NEW.id);
END;

-- Original, UNSANITIZED content. Sanitization happens at read time in mail-core.
CREATE TABLE message_bodies (
  message_id TEXT PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
  text_body TEXT,
  html_body TEXT,
  raw_headers TEXT,
  search_text TEXT,
  truncated INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE attachments (
  id TEXT PRIMARY KEY,
  message_id TEXT NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
  ordinal INTEGER NOT NULL,
  filename TEXT NOT NULL,
  mime_type TEXT NOT NULL,
  size_bytes INTEGER NOT NULL DEFAULT 0,
  inline INTEGER NOT NULL DEFAULT 0,
  content_id TEXT,
  part_ref TEXT NOT NULL,
  preview TEXT NOT NULL DEFAULT 'none' CHECK (preview IN ('none','image','pdf','text')),
  blob_id TEXT
) STRICT;
CREATE INDEX attachments_message ON attachments (message_id, ordinal);
CREATE INDEX attachments_blob ON attachments (blob_id) WHERE blob_id IS NOT NULL;

-- RFC Message-IDs of removed messages, so header threading can reattach a
-- re-synced copy (e.g. after an IMAP UIDVALIDITY reset) to its retained conversation.
CREATE TABLE message_tombstones (
  account_id TEXT NOT NULL,
  rfc_message_id TEXT NOT NULL,
  conversation_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (account_id, rfc_message_id),
  FOREIGN KEY (conversation_id, account_id) REFERENCES conversations (id, account_id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX message_tombstones_conversation ON message_tombstones (conversation_id);

CREATE TABLE conversation_meta (
  conversation_id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0,1)),
  priority TEXT NOT NULL DEFAULT 'normal' CHECK (priority IN ('high','normal','low')),
  updated_at INTEGER NOT NULL,
  FOREIGN KEY (conversation_id, account_id) REFERENCES conversations (id, account_id) ON DELETE CASCADE
) STRICT;
CREATE INDEX conversation_meta_pinned ON conversation_meta (conversation_id) WHERE pinned = 1;

CREATE TABLE snoozes (
  id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL,
  account_id TEXT NOT NULL,
  wake_at INTEGER NOT NULL,
  timezone TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('active','woken','cancelled')),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  FOREIGN KEY (conversation_id, account_id) REFERENCES conversations (id, account_id) ON DELETE CASCADE
) STRICT;
CREATE UNIQUE INDEX snoozes_active ON snoozes (conversation_id) WHERE state = 'active';
CREATE INDEX snoozes_due ON snoozes (wake_at) WHERE state = 'active';
CREATE INDEX snoozes_conversation ON snoozes (conversation_id);

CREATE TABLE drafts (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('new','reply','reply_all','forward')),
  identity_id TEXT NOT NULL,
  to_json TEXT NOT NULL DEFAULT '[]',
  cc_json TEXT NOT NULL DEFAULT '[]',
  bcc_json TEXT NOT NULL DEFAULT '[]',
  subject TEXT NOT NULL DEFAULT '',
  body_text TEXT NOT NULL DEFAULT '',
  body_html TEXT,
  in_reply_to_message_id TEXT REFERENCES messages (id) ON DELETE SET NULL,
  in_reply_to_rfc_id TEXT,
  references_json TEXT NOT NULL DEFAULT '[]',
  conversation_id TEXT REFERENCES conversations (id) ON DELETE SET NULL,
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  provider_draft_key TEXT,
  sync_state TEXT NOT NULL DEFAULT 'local' CHECK (sync_state IN ('local','syncing','synced','error')),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX drafts_account ON drafts (account_id, updated_at);
CREATE INDEX drafts_conversation ON drafts (conversation_id) WHERE conversation_id IS NOT NULL;
CREATE INDEX drafts_in_reply_to ON drafts (in_reply_to_message_id) WHERE in_reply_to_message_id IS NOT NULL;
CREATE UNIQUE INDEX drafts_provider_key
  ON drafts (account_id, provider_draft_key) WHERE provider_draft_key IS NOT NULL;

CREATE TABLE draft_attachments (
  id TEXT PRIMARY KEY,
  draft_id TEXT NOT NULL REFERENCES drafts (id) ON DELETE CASCADE,
  filename TEXT NOT NULL,
  mime_type TEXT NOT NULL,
  size_bytes INTEGER NOT NULL,
  blob_id TEXT NOT NULL,
  created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX draft_attachments_draft ON draft_attachments (draft_id, created_at);
CREATE INDEX draft_attachments_blob ON draft_attachments (blob_id);

CREATE TABLE pending_mutations (
  seq INTEGER PRIMARY KEY,
  id TEXT NOT NULL UNIQUE,
  operation_id TEXT NOT NULL,
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  type TEXT NOT NULL,
  payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
  undo_json TEXT CHECK (undo_json IS NULL OR json_valid(undo_json)),
  status TEXT NOT NULL CHECK (status IN ('queued','in_flight','applied','failed')),
  attempts INTEGER NOT NULL DEFAULT 0,
  next_attempt_at INTEGER NOT NULL,
  error_category TEXT,
  error_message TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX pending_mutations_queue ON pending_mutations (account_id, status, seq);
CREATE INDEX pending_mutations_operation ON pending_mutations (operation_id);

CREATE TABLE pending_mutation_conversations (
  mutation_id TEXT NOT NULL REFERENCES pending_mutations (id) ON DELETE CASCADE,
  conversation_id TEXT NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
  PRIMARY KEY (mutation_id, conversation_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX pending_mutation_conversations_conversation
  ON pending_mutation_conversations (conversation_id);

CREATE TABLE operations (
  operation_id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  fingerprint TEXT,
  result_json TEXT NOT NULL CHECK (json_valid(result_json)),
  created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX operations_created ON operations (created_at);

CREATE TABLE send_jobs (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  draft_id TEXT REFERENCES drafts (id) ON DELETE SET NULL,
  idempotency_key TEXT NOT NULL UNIQUE,
  status TEXT NOT NULL CHECK (status IN ('undo_window','scheduled','sending','sent','failed','unknown','cancelled')),
  subject TEXT NOT NULL DEFAULT '',
  recipient_count INTEGER NOT NULL DEFAULT 0,
  send_at INTEGER NOT NULL,
  claimed_at INTEGER,
  claim_token TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  rfc_message_id TEXT,
  raw_blob_id TEXT,
  identity_id TEXT,
  envelope_json TEXT CHECK (envelope_json IS NULL OR json_valid(envelope_json)),
  error_category TEXT,
  error_message TEXT,
  sent_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX send_jobs_due ON send_jobs (send_at, id) WHERE status IN ('undo_window','scheduled');
CREATE INDEX send_jobs_status ON send_jobs (status);
CREATE INDEX send_jobs_account ON send_jobs (account_id, created_at);
CREATE INDEX send_jobs_raw_blob ON send_jobs (raw_blob_id) WHERE raw_blob_id IS NOT NULL;

CREATE TABLE sync_cursors (
  account_id TEXT PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
  cursor TEXT,
  phase TEXT NOT NULL DEFAULT 'idle'
    CHECK (phase IN ('idle','initial','incremental','backoff','auth_required','error','paused')),
  last_success_at INTEGER,
  last_attempt_at INTEGER,
  next_retry_at INTEGER,
  error_category TEXT,
  error_message TEXT,
  progress_done INTEGER,
  progress_total INTEGER,
  coverage_complete INTEGER NOT NULL DEFAULT 0,
  tls_json TEXT CHECK (tls_json IS NULL OR json_valid(tls_json)),
  updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE sessions (
  id TEXT PRIMARY KEY,
  token_hash TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL CHECK (kind IN ('desktop','browser')),
  device_name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_seen_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
) STRICT;
CREATE INDEX sessions_expiry ON sessions (expires_at);

CREATE TABLE preferences (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  json TEXT NOT NULL CHECK (json_valid(json)),
  updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE security_events (
  seq INTEGER PRIMARY KEY,
  at INTEGER NOT NULL,
  type TEXT NOT NULL,
  session_id TEXT,
  account_id TEXT,
  detail_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(detail_json))
) STRICT;
CREATE INDEX security_events_at ON security_events (at);

-- Contentless full-text index (rowid = messages.pk). Contentless: the index
-- does not keep a second copy of the text; contentless_delete allows purging.
CREATE VIRTUAL TABLE messages_fts USING fts5 (
  subject, sender, recipients, body,
  content = '', contentless_delete = 1,
  tokenize = 'unicode61 remove_diacritics 2'
);
`;
