//! Schema DDL, one constant per migration. Never edit a released migration:
//! append a new one in `migrations.rs`.
//!
//! Conventions: timestamps are epoch milliseconds (INTEGER); application ids
//! are ULIDs (TEXT); every provider identifier is scoped by
//! `UNIQUE (account_id, provider_key)`; child rows carry `account_id` with
//! composite foreign keys so a row can never link to another account's data.

/// Migration 1: the mail model of the legacy TypeScript store.
pub(crate) const MIGRATION_1: &str = r"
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
  role TEXT CHECK (role IN ('inbox','archive','drafts','sent','trash','junk','all','starred','important')),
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
  placement TEXT NOT NULL DEFAULT 'archive' CHECK (placement IN ('inbox','archive','sent','drafts','trash','junk')),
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

-- Mailbox counters are maintained by triggers so they never drift from membership.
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

-- ORIGINAL, UNSANITIZED content. Sanitization happens at read time in offtray-mail.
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

-- Contentless full-text index (rowid = messages.pk): the index keeps no second
-- copy of the text; contentless_delete allows purging rows.
CREATE VIRTUAL TABLE messages_fts USING fts5 (
  subject, sender, recipients, body,
  content = '', contentless_delete = 1,
  tokenize = 'unicode61 remove_diacritics 2'
);
";

/// Migration 2: what the Rust port adds. Backfills run in `migrations.rs`
/// after this DDL, in the same transaction.
pub(crate) const MIGRATION_2: &str = r"
-- Registry of sealed blob files (raw messages, attachments). The file is
-- written and fsynced before its row is inserted; rows are referenced by id
-- from messages.raw_blob_id, attachments.blob_id, draft_attachments.blob_id
-- and send_jobs.raw_blob_id.
CREATE TABLE blobs (
  id TEXT PRIMARY KEY,
  account_id TEXT REFERENCES accounts (id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('raw_message','attachment','draft_attachment','outbound_message','other')),
  size_bytes INTEGER NOT NULL,
  stored_bytes INTEGER NOT NULL,
  created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX blobs_account ON blobs (account_id);
CREATE INDEX blobs_created ON blobs (created_at);

-- Every RFC Message-ID a message points at (In-Reply-To and the full
-- References list), so header threading also finds a stored descendant when
-- its ancestor arrives later.
CREATE TABLE message_refs (
  account_id TEXT NOT NULL,
  rfc_id TEXT NOT NULL,
  message_pk INTEGER NOT NULL REFERENCES messages (pk) ON DELETE CASCADE,
  PRIMARY KEY (account_id, rfc_id, message_pk)
) STRICT, WITHOUT ROWID;
CREATE INDEX message_refs_message ON message_refs (message_pk);

-- People the account has corresponded with, for recipient suggestions.
CREATE TABLE correspondents (
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  address_lc TEXT NOT NULL,
  address TEXT NOT NULL,
  name TEXT,
  name_lc TEXT NOT NULL DEFAULT '',
  first_seen_at INTEGER NOT NULL,
  last_seen_at INTEGER NOT NULL,
  sent_count INTEGER NOT NULL DEFAULT 0,
  received_count INTEGER NOT NULL DEFAULT 0,
  seen_count INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (account_id, address_lc)
) STRICT, WITHOUT ROWID;
CREATE INDEX correspondents_recent ON correspondents (account_id, last_seen_at);
CREATE INDEX correspondents_address ON correspondents (address_lc);

-- Item totals of the drafts view without a full scan.
CREATE INDEX conversations_drafts ON conversations (id) WHERE n_drafts > 0;

-- Small opaque adapter-private state per account (not credentials, not the cursor).
CREATE TABLE adapter_state (
  account_id TEXT PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;

/* ------------------------------------------------------------ authentication */

-- Device sessions. Only a hash of the bearer token is stored.
CREATE TABLE sessions (
  id TEXT PRIMARY KEY,
  token_hash BLOB NOT NULL UNIQUE,
  csrf_secret BLOB NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('desktop','browser')),
  device_name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_seen_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  revoked_at INTEGER
) STRICT;
CREATE INDEX sessions_expiry ON sessions (expires_at);

CREATE TABLE passkeys (
  id TEXT PRIMARY KEY,
  credential_id BLOB NOT NULL UNIQUE,
  credential BLOB NOT NULL,
  name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_used_at INTEGER
) STRICT;

CREATE TABLE recovery_codes (
  seq INTEGER PRIMARY KEY,
  code_hash BLOB NOT NULL UNIQUE,
  generation INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  used_at INTEGER
) STRICT;
CREATE INDEX recovery_codes_generation ON recovery_codes (generation);

CREATE TABLE one_time_codes (
  id TEXT PRIMARY KEY,
  code_hash BLOB NOT NULL UNIQUE,
  purpose TEXT NOT NULL CHECK (purpose IN ('owner_setup','pairing')),
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  used_at INTEGER,
  attempts INTEGER NOT NULL DEFAULT 0,
  max_attempts INTEGER NOT NULL CHECK (max_attempts >= 1),
  created_by_session TEXT
) STRICT;
CREATE INDEX one_time_codes_purpose ON one_time_codes (purpose, expires_at);

-- Single row: origins approved by the owner and the WebAuthn relying-party id.
CREATE TABLE host_config (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  origins_json TEXT NOT NULL CHECK (json_valid(origins_json)),
  relying_party_id TEXT,
  updated_at INTEGER NOT NULL
) STRICT;

-- Server-wide facts that never revert (e.g. owner_enrolled_at).
CREATE TABLE server_meta (
  k TEXT PRIMARY KEY,
  v TEXT NOT NULL
) STRICT;

-- Backfill: index In-Reply-To and References of every existing message.
INSERT OR IGNORE INTO message_refs (account_id, rfc_id, message_pk)
  SELECT m.account_id, j.value, m.pk FROM messages m, json_each(m.references_json) j
  WHERE j.type = 'text' AND length(j.value) > 0;
INSERT OR IGNORE INTO message_refs (account_id, rfc_id, message_pk)
  SELECT account_id, in_reply_to, pk FROM messages
  WHERE in_reply_to IS NOT NULL AND length(in_reply_to) > 0;
";

/// Migration 3: what the sync engine needs on top of the mail model.
///
/// - `messages.seen_gen` / `sync_cursors.reconcile_gen`, `reconciling`: a
///   full reconciliation (after `invalid_cursor`) stamps every message it
///   sees with the account's generation and removes the unseen ones at the
///   end, without holding the key set in memory and across restarts.
/// - `sync_cursors.window_since`, `backfill`: the initial-sync window in use
///   (`NULL` = all history) and whether a history backfill pass is running.
/// - `messages.copy_of`: a folder copy of another stored message (same
///   message in another folder, e.g. Inbox and Sent); conversation details
///   and counts show one logical message per copy group.
/// - `drafts.send_job_id`: the draft is queued in the outbox (hidden from
///   the draft list and locked until the send is cancelled or fails).
pub(crate) const MIGRATION_3: &str = r"
ALTER TABLE messages ADD COLUMN seen_gen INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN copy_of TEXT;
CREATE INDEX messages_copy_of ON messages (copy_of) WHERE copy_of IS NOT NULL;
CREATE INDEX messages_body_pending ON messages (account_id, received_at)
  WHERE body_state = 'pending';
ALTER TABLE sync_cursors ADD COLUMN reconcile_gen INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_cursors ADD COLUMN reconciling INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_cursors ADD COLUMN window_since INTEGER;
ALTER TABLE sync_cursors ADD COLUMN backfill INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN send_job_id TEXT;
CREATE INDEX drafts_send_job ON drafts (send_job_id) WHERE send_job_id IS NOT NULL;
";

/// Migration 4: the caller supplies session and passkey ids; sessions carry
/// the sign-in time the re-authentication rule uses (`NULL`: `created_at`);
/// one-time codes carry the sign-in time a session created with them
/// inherits. The attempt columns of `one_time_codes` stay but are no longer
/// used (codes are not burned by wrong guesses any more).
pub(crate) const MIGRATION_4: &str = r"
ALTER TABLE sessions ADD COLUMN authenticated_at INTEGER;
ALTER TABLE one_time_codes ADD COLUMN authenticated_at INTEGER;
";

/// Migration 5: messages whose body is too expensive to display safely
/// (security review F-10). Recorded once per message and sanitizer version,
/// so the work is never repeated; removed with the message.
pub(crate) const MIGRATION_5: &str = r"
CREATE TABLE render_blocks (
  message_id TEXT PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
  sanitizer_version INTEGER NOT NULL,
  stage TEXT NOT NULL CHECK (stage IN ('parse','sanitize')),
  recorded_at INTEGER NOT NULL
) STRICT;
";

/// Migration 6: the owner's local AI settings (single row, JSON validated by
/// the contracts rules on every read and write). Off by default: no row
/// means the defaults. Derived AI results are never stored.
pub(crate) const MIGRATION_AI: &str = r"
CREATE TABLE ai_settings (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  json TEXT NOT NULL CHECK (json_valid(json)),
  updated_at INTEGER NOT NULL
) STRICT;
";

/// Migration 7: Web Push (self-contained; see `repos::push`).
///
/// - `push_subscriptions`: one browser push subscription per device session.
///   The endpoint is a capability URL and the keys are the browser's; all of
///   it stays in this encrypted database. Removed with its session: deleted
///   sessions cascade, and the trigger removes them the moment a session is
///   revoked (logout, device removal, revoke-all). Session rotation moves
///   them to the new session before revoking the old one.
/// - `push_settings`: single row with the owner's push preferences and the
///   VAPID public key. The private key is in the secret store, never here.
pub(crate) const MIGRATION_PUSH: &str = r"
CREATE TABLE push_subscriptions (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
  endpoint TEXT NOT NULL UNIQUE,
  service TEXT NOT NULL CHECK (service IN ('apple','google','mozilla','microsoft')),
  p256dh BLOB NOT NULL CHECK (length(p256dh) = 65),
  auth BLOB NOT NULL CHECK (length(auth) = 16),
  created_at INTEGER NOT NULL,
  last_success_at INTEGER,
  last_failure_at INTEGER,
  failures INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX push_subscriptions_session ON push_subscriptions (session_id);

CREATE TRIGGER push_subscriptions_session_revoked
AFTER UPDATE OF revoked_at ON sessions
WHEN NEW.revoked_at IS NOT NULL
BEGIN
  DELETE FROM push_subscriptions WHERE session_id = NEW.id;
END;

CREATE TABLE push_settings (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  preferences_json TEXT NOT NULL CHECK (json_valid(preferences_json)),
  vapid_public_key TEXT,
  updated_at INTEGER NOT NULL
) STRICT;
";

/// Migration 8: provider draft synchronization (ADR 0023).
///
/// `drafts`: the per-draft Message-ID token and the sequence number of the
/// last copy Offtray stored, that copy's Message-ID, the key of the copy
/// sync has seen (`provider_linked_key`), the revision the provider copy
/// holds, the push schedule (debounce, deadline, attempts) and the conflict
/// flag. `draft_provider_deletes`: the durable queue of provider drafts to
/// delete (replaced copies, discarded and sent drafts) with the Message-ID
/// and token of the draft they belonged to; completed rows stay for a while
/// so copies still in the local mirror are not imported again.
pub(crate) const MIGRATION_DRAFT_SYNC: &str = r"
ALTER TABLE drafts ADD COLUMN provider_token TEXT;
ALTER TABLE drafts ADD COLUMN provider_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN provider_message_id TEXT;
ALTER TABLE drafts ADD COLUMN provider_linked_key TEXT;
ALTER TABLE drafts ADD COLUMN provider_revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN push_after INTEGER;
ALTER TABLE drafts ADD COLUMN push_deadline INTEGER;
ALTER TABLE drafts ADD COLUMN push_attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN sync_conflict INTEGER NOT NULL DEFAULT 0 CHECK (sync_conflict IN (0,1));
CREATE INDEX drafts_push_due ON drafts (push_after) WHERE push_after IS NOT NULL;
CREATE INDEX drafts_provider_message
  ON drafts (account_id, provider_message_id) WHERE provider_message_id IS NOT NULL;

CREATE TABLE draft_provider_deletes (
  id INTEGER PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  provider_key TEXT NOT NULL,
  rfc_message_id TEXT,
  provider_token TEXT,
  state TEXT NOT NULL CHECK (state IN ('pending','done','failed')),
  attempts INTEGER NOT NULL DEFAULT 0,
  next_attempt_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  finished_at INTEGER,
  UNIQUE (account_id, provider_key)
) STRICT;
CREATE INDEX draft_provider_deletes_due
  ON draft_provider_deletes (next_attempt_at) WHERE state = 'pending';
";

/// Migration 9: app-only folders and routing rules (ADR 0025).
///
/// - `messages.topic`: the topic detected from headers when the message was
///   first stored (`NULL` for mail stored before, never backfilled).
///   `messages.from_address` / `from_domain`: the first From address and its
///   domain, lowercased, the structured values rules match (backfilled from
///   `from_json` by the migration).
/// - `folders`: name (unique ignoring case through `name_key`), colour,
///   position and `skip_inbox`.
/// - `folder_rules`: `(kind, value, account)` is unique, with `NULL`
///   (every account) as one value. Deleted with their folder or account.
/// - `conversation_folders`: at most one row per conversation. `folder_id`
///   `NULL` is an opt-out (taken out of a folder by hand). Deleted with the
///   conversation (and so with the account) or the folder.
pub(crate) const MIGRATION_FOLDERS: &str = r"
ALTER TABLE messages ADD COLUMN topic TEXT
  CHECK (topic IS NULL OR topic IN ('newsletter','notification','mailing_list'));
ALTER TABLE messages ADD COLUMN from_address TEXT;
ALTER TABLE messages ADD COLUMN from_domain TEXT;

CREATE TABLE folders (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  name_key TEXT NOT NULL,
  color_index INTEGER NOT NULL DEFAULT 0 CHECK (color_index BETWEEN 0 AND 7),
  skip_inbox INTEGER NOT NULL DEFAULT 0 CHECK (skip_inbox IN (0,1)),
  position INTEGER NOT NULL CHECK (position >= 0),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX folders_name_key ON folders (name_key);
CREATE INDEX folders_position ON folders (position, id);

CREATE TABLE folder_rules (
  id TEXT PRIMARY KEY,
  folder_id TEXT NOT NULL REFERENCES folders (id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('sender','domain','topic')),
  value TEXT NOT NULL CHECK (length(value) BETWEEN 1 AND 320),
  account_id TEXT REFERENCES accounts (id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX folder_rules_match ON folder_rules (kind, value, coalesce(account_id, ''));
CREATE INDEX folder_rules_folder ON folder_rules (folder_id, created_at, id);
CREATE INDEX folder_rules_account ON folder_rules (account_id) WHERE account_id IS NOT NULL;

CREATE TABLE conversation_folders (
  conversation_id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  folder_id TEXT REFERENCES folders (id) ON DELETE CASCADE,
  updated_at INTEGER NOT NULL,
  FOREIGN KEY (conversation_id, account_id) REFERENCES conversations (id, account_id) ON DELETE CASCADE
) STRICT;
CREATE INDEX conversation_folders_folder
  ON conversation_folders (folder_id, conversation_id) WHERE folder_id IS NOT NULL;
";

/// One row per account. Only placement-based unread counts are stored.
/// Snoozes, folder settings and pins are applied at read time.
pub(crate) const MIGRATION_COUNTS: &str = "
CREATE INDEX conversation_meta_high ON conversation_meta (conversation_id) WHERE priority = 'high';

CREATE TABLE account_stats (
  account_id TEXT PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
  messages INTEGER NOT NULL DEFAULT 0 CHECK (messages >= 0),
  indexed_bodies INTEGER NOT NULL DEFAULT 0 CHECK (indexed_bodies BETWEEN 0 AND messages),
  inbox INTEGER NOT NULL DEFAULT 0 CHECK (inbox >= 0),
  done INTEGER NOT NULL DEFAULT 0 CHECK (done >= 0),
  drafts INTEGER NOT NULL DEFAULT 0 CHECK (drafts >= 0),
  sent INTEGER NOT NULL DEFAULT 0 CHECK (sent >= 0),
  junk INTEGER NOT NULL DEFAULT 0 CHECK (junk >= 0),
  trash INTEGER NOT NULL DEFAULT 0 CHECK (trash >= 0),
  all_mail INTEGER NOT NULL DEFAULT 0 CHECK (all_mail >= 0)
) STRICT, WITHOUT ROWID;

INSERT INTO account_stats (account_id, messages, indexed_bodies, inbox, done, drafts, sent, junk, trash, all_mail)
SELECT a.id, coalesce(m.total, 0), coalesce(m.bodies, 0),
       coalesce(u.inbox, 0), coalesce(u.done, 0), coalesce(u.drafts, 0),
       coalesce(u.sent, 0), coalesce(u.junk, 0), coalesce(u.trash, 0), coalesce(u.all_mail, 0)
FROM accounts a
LEFT JOIN (
  SELECT account_id, count(*) AS total, sum(body_indexed) AS bodies
  FROM messages GROUP BY account_id
) m ON m.account_id = a.id
LEFT JOIN (
  SELECT account_id, sum(n_inbox > 0) AS inbox, sum(n_archive > 0 AND n_inbox = 0) AS done,
         sum(n_drafts > 0) AS drafts, sum(n_sent > 0) AS sent, sum(n_junk > 0) AS junk,
         sum(n_trash > 0) AS trash, sum(message_count > n_trash + n_junk) AS all_mail
  FROM conversations WHERE unread_count > 0 AND message_count > 0 GROUP BY account_id
) u ON u.account_id = a.id;

CREATE TRIGGER stats_account_insert AFTER INSERT ON accounts BEGIN
  INSERT INTO account_stats (account_id) VALUES (NEW.id);
END;
CREATE TRIGGER stats_message_insert AFTER INSERT ON messages BEGIN
  UPDATE account_stats SET messages = messages + 1, indexed_bodies = indexed_bodies + NEW.body_indexed
  WHERE account_id = NEW.account_id;
END;
CREATE TRIGGER stats_message_delete AFTER DELETE ON messages BEGIN
  UPDATE account_stats SET messages = messages - 1, indexed_bodies = indexed_bodies - OLD.body_indexed
  WHERE account_id = OLD.account_id;
END;
CREATE TRIGGER stats_message_body AFTER UPDATE OF body_indexed ON messages
WHEN OLD.body_indexed <> NEW.body_indexed AND OLD.account_id = NEW.account_id BEGIN
  UPDATE account_stats SET indexed_bodies = indexed_bodies + NEW.body_indexed - OLD.body_indexed
  WHERE account_id = NEW.account_id;
END;
CREATE TRIGGER stats_message_move AFTER UPDATE OF account_id ON messages
WHEN OLD.account_id <> NEW.account_id BEGIN
  UPDATE account_stats SET messages = messages - 1, indexed_bodies = indexed_bodies - OLD.body_indexed
  WHERE account_id = OLD.account_id;
  UPDATE account_stats SET messages = messages + 1, indexed_bodies = indexed_bodies + NEW.body_indexed
  WHERE account_id = NEW.account_id;
END;
";
