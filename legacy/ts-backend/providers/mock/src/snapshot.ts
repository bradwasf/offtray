/**
 * Snapshot format for the mock server's mutable state. It holds only what is
 * not re-derivable from the dataset seed: touched/added rows, tombstones,
 * mailbox changes, the change log (so issued cursors stay valid), sent mail
 * and counters. Restored input is validated with a schema like any other
 * external input.
 */
import { z } from 'zod';

const Address = z.object({ name: z.string().nullable(), address: z.string() });

const Headers = z.object({
  messageId: z.string().nullable(),
  inReplyTo: z.string().nullable(),
  references: z.array(z.string()),
  subject: z.string(),
  date: z.number().nullable(),
  from: z.array(Address),
  to: z.array(Address),
  cc: z.array(Address),
  bcc: z.array(Address),
  replyTo: z.array(Address),
});

const Role = z
  .enum(['inbox', 'archive', 'drafts', 'sent', 'trash', 'junk', 'all', 'starred', 'important'])
  .nullable();

export const MailboxSnapshot = z.object({
  key: z.string(),
  ord: z.number().int(),
  kind: z.enum(['folder', 'label']),
  role: Role,
  name: z.string(),
  path: z.array(z.string()),
  parentKey: z.string().nullable(),
  selectable: z.boolean(),
  uidValidity: z.number().int(),
  initialUidValidity: z.number().int(),
  uidNext: z.number().int(),
  createdSeq: z.number().int(),
  logicalId: z.string().nullable(),
});

/** Flags packed as a 4-character string of 0/1: seen, flagged, answered, draft. */
const PackedFlags = z.string().regex(/^[01]{4}$/);

export const RowSnapshot = z.union([
  z.object({ row: z.number().int().nonnegative(), tomb: z.literal(true) }),
  z.object({
    row: z.number().int().nonnegative(),
    key: z.string(),
    base: z.number().int().nonnegative().nullable(),
    extra: z
      .object({
        raw: z.string(),
        headers: Headers,
        snippet: z.string().nullable(),
        hasAttachments: z.boolean(),
      })
      .nullable(),
    mailboxKeys: z.array(z.string()),
    flags: PackedFlags,
    receivedAt: z.number(),
    createdSeq: z.number().int().nonnegative(),
    threadKey: z.string(),
    uid: z.number().int().nullable(),
  }),
]);

export const LogEntrySnapshot = z.union([
  z.object({ s: z.number().int(), t: z.literal('add'), row: z.number().int() }),
  z.object({ s: z.number().int(), t: z.literal('flags'), row: z.number().int() }),
  z.object({
    s: z.number().int(),
    t: z.literal('labels'),
    row: z.number().int(),
    add: z.array(z.string()),
    remove: z.array(z.string()),
  }),
  z.object({ s: z.number().int(), t: z.literal('remove'), key: z.string() }),
  z.object({ s: z.number().int(), t: z.literal('mailbox'), key: z.string() }),
  z.object({ s: z.number().int(), t: z.literal('mailbox_remove'), key: z.string() }),
  z.object({ s: z.number().int(), t: z.literal('mailbox_reset'), key: z.string() }),
]);

export const SentSnapshot = z.object({
  id: z.number().int(),
  at: z.number(),
  messageId: z.string(),
  envelope: z.object({ from: z.string(), to: z.array(z.string()) }),
  identityKey: z.string(),
  rawHadBccHeader: z.boolean(),
  outcome: z.enum(['accepted', 'ambiguous']),
  raw: z.string(),
});

export const ServerSnapshot = z.object({
  v: z.literal(1),
  config: z.object({
    dataset: z.string(),
    persona: z.string(),
    seed: z.string(),
    now: z.number(),
    size: z.number().int(),
    model: z.enum(['labels', 'folders']),
  }),
  epoch: z.number().int().positive(),
  seq: z.number().int().nonnegative(),
  logStart: z.number().int().nonnegative(),
  nextRow: z.number().int().nonnegative(),
  nextMailboxOrd: z.number().int().nonnegative(),
  nextSentId: z.number().int().nonnegative(),
  liveCounter: z.number().int().nonnegative(),
  mailboxes: z.array(MailboxSnapshot),
  rows: z.array(RowSnapshot),
  log: z.array(LogEntrySnapshot),
  sent: z.array(SentSnapshot),
});
export type ServerSnapshot = z.infer<typeof ServerSnapshot>;
