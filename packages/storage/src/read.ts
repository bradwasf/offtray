import type {
  AccountId,
  AttachmentId,
  AttachmentMeta,
  BodyState,
  ConversationId,
  ConversationSummary,
  EmailAddress,
  MailboxId,
  MailboxRole,
  MessageId,
  MessageSummary,
  Priority,
} from '@shm/contracts';
import type { Ctx } from './context';
import { addresses, parseJson, toBool, toIso } from './util';

/** Columns every conversation-summary query selects (alias `c`, `cm`, `s`). */
export const SUMMARY_SELECT = `
SELECT c.id, c.account_id, c.subject, c.snippet, c.participants_json, c.last_message_at,
       c.message_count, c.unread_count, c.draft_count, c.has_attachments, c.starred,
       coalesce(cm.pinned, 0) AS pinned, coalesce(cm.priority, 'normal') AS priority,
       s.wake_at AS snooze_wake_at
FROM conversations c
LEFT JOIN conversation_meta cm ON cm.conversation_id = c.id
LEFT JOIN snoozes s ON s.conversation_id = c.id AND s.state = 'active'`;

export interface SummaryRow {
  id: string;
  account_id: string;
  subject: string;
  snippet: string;
  participants_json: string;
  last_message_at: number;
  message_count: number;
  unread_count: number;
  draft_count: number;
  has_attachments: number;
  starred: number;
  pinned: number;
  priority: string;
  snooze_wake_at: number | null;
}

/** Build `ConversationSummary` objects for a page of rows (3 queries for the whole page). */
export function buildConversationSummaries(
  ctx: Ctx,
  rows: SummaryRow[],
  now: number,
): ConversationSummary[] {
  if (rows.length === 0) return [];
  const ids = JSON.stringify(rows.map((r) => r.id));
  const locations = ctx.all<{ cid: string; mid: string; role: MailboxRole | null }>(
    `SELECT DISTINCT m.conversation_id AS cid, mm.mailbox_id AS mid, mb.role AS role
     FROM messages m
     JOIN message_mailboxes mm ON mm.message_id = m.id
     JOIN mailboxes mb ON mb.id = mm.mailbox_id
     WHERE m.conversation_id IN (SELECT value FROM json_each(?))
     ORDER BY mb.name, mm.mailbox_id`,
    ids,
  );
  const status = ctx.all<{ cid: string; pending: number; failed: number }>(
    `SELECT pmc.conversation_id AS cid,
            max(pm.status IN ('queued','in_flight')) AS pending,
            max(pm.status = 'failed') AS failed
     FROM pending_mutation_conversations pmc
     JOIN pending_mutations pm ON pm.id = pmc.mutation_id
     WHERE pmc.conversation_id IN (SELECT value FROM json_each(?))
     GROUP BY pmc.conversation_id`,
    ids,
  );
  const loc = new Map<string, { roles: Set<MailboxRole>; mailboxIds: MailboxId[] }>();
  for (const l of locations) {
    let e = loc.get(l.cid);
    if (!e) {
      e = { roles: new Set(), mailboxIds: [] };
      loc.set(l.cid, e);
    }
    if (l.role) e.roles.add(l.role);
    if (!e.mailboxIds.includes(l.mid as MailboxId)) e.mailboxIds.push(l.mid as MailboxId);
  }
  const st = new Map(status.map((s) => [s.cid, s]));
  return rows.map((r) => ({
    id: r.id as ConversationId,
    accountId: r.account_id as AccountId,
    subject: r.subject,
    snippet: r.snippet,
    participants: parseJson<EmailAddress[]>(r.participants_json, []),
    lastMessageAt: toIso(r.last_message_at),
    messageCount: r.message_count,
    unreadCount: r.unread_count,
    draftCount: r.draft_count,
    hasAttachments: toBool(r.has_attachments),
    starred: toBool(r.starred),
    pinned: toBool(r.pinned),
    priority: r.priority as Priority,
    snoozedUntil:
      r.snooze_wake_at !== null && r.snooze_wake_at > now ? toIso(r.snooze_wake_at) : null,
    roles: [...(loc.get(r.id)?.roles ?? [])].sort(),
    mailboxIds: loc.get(r.id)?.mailboxIds ?? [],
    pending: toBool(st.get(r.id)?.pending ?? 0),
    failed: toBool(st.get(r.id)?.failed ?? 0),
  }));
}

export const MESSAGE_SELECT = `
SELECT m.id, m.account_id, m.conversation_id, m.from_json, m.to_json, m.cc_json, m.bcc_json,
       m.reply_to_json, m.delivered_to, m.subject, m.snippet, m.sent_at, m.received_at,
       m.unread, m.starred, m.answered, m.is_draft, m.has_attachments, m.size_bytes, m.body_state
FROM messages m`;

export interface MessageRow {
  id: string;
  account_id: string;
  conversation_id: string;
  from_json: string | null;
  to_json: string;
  cc_json: string;
  bcc_json: string;
  reply_to_json: string;
  delivered_to: string | null;
  subject: string;
  snippet: string;
  sent_at: number | null;
  received_at: number;
  unread: number;
  starred: number;
  answered: number;
  is_draft: number;
  has_attachments: number;
  size_bytes: number;
  body_state: string;
}

export interface AttachmentRow {
  id: string;
  message_id: string;
  filename: string;
  mime_type: string;
  size_bytes: number;
  inline: number;
  preview: string;
}

export function toAttachmentMeta(a: AttachmentRow): AttachmentMeta {
  return {
    id: a.id as AttachmentId,
    messageId: a.message_id as MessageId,
    filename: a.filename,
    mimeType: a.mime_type,
    sizeBytes: a.size_bytes,
    inline: toBool(a.inline),
    preview: a.preview as AttachmentMeta['preview'],
  };
}

export function buildMessageSummaries(ctx: Ctx, rows: MessageRow[]): MessageSummary[] {
  if (rows.length === 0) return [];
  const ids = JSON.stringify(rows.map((r) => r.id));
  const memberships = ctx.all<{ message_id: string; mailbox_id: string }>(
    `SELECT message_id, mailbox_id FROM message_mailboxes
     WHERE message_id IN (SELECT value FROM json_each(?)) ORDER BY mailbox_id`,
    ids,
  );
  const atts = ctx.all<AttachmentRow>(
    `SELECT id, message_id, filename, mime_type, size_bytes, inline, preview FROM attachments
     WHERE message_id IN (SELECT value FROM json_each(?)) ORDER BY message_id, ordinal`,
    ids,
  );
  const mb = new Map<string, MailboxId[]>();
  for (const m of memberships) {
    const list = mb.get(m.message_id) ?? [];
    list.push(m.mailbox_id as MailboxId);
    mb.set(m.message_id, list);
  }
  const at = new Map<string, AttachmentMeta[]>();
  for (const a of atts) {
    const list = at.get(a.message_id) ?? [];
    list.push(toAttachmentMeta(a));
    at.set(a.message_id, list);
  }
  return rows.map((r) => ({
    id: r.id as MessageId,
    accountId: r.account_id as AccountId,
    conversationId: r.conversation_id as ConversationId,
    from: parseJson<EmailAddress | null>(r.from_json, null),
    to: addresses(r.to_json),
    cc: addresses(r.cc_json),
    bcc: addresses(r.bcc_json),
    replyTo: addresses(r.reply_to_json),
    deliveredTo: r.delivered_to,
    subject: r.subject,
    snippet: r.snippet,
    sentAt: r.sent_at === null ? null : toIso(r.sent_at),
    receivedAt: toIso(r.received_at),
    unread: toBool(r.unread),
    starred: toBool(r.starred),
    answered: toBool(r.answered),
    isDraft: toBool(r.is_draft),
    hasAttachments: toBool(r.has_attachments),
    sizeBytes: r.size_bytes,
    mailboxIds: mb.get(r.id) ?? [],
    attachments: at.get(r.id) ?? [],
    bodyState: r.body_state as BodyState,
  }));
}
