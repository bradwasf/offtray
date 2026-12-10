# 0025. App-only folders and routing rules

**Status:** accepted

## Context

Owners want their own folders, and want mail to land in them on its own:
everything from one sender or domain, or everything of a kind ("newsletters",
"notifications"). Provider folders cannot carry this today. No adapter can
create a mailbox (`createMailbox` is false everywhere), the three providers
model folders differently (labels on Gmail, exclusive folders on IMAP and
Graph), and server-side filters are provider-specific and mostly unreachable
through the APIs Offtray uses.

Local AI (ADR 0019) could classify mail, but its output is a suggestion that
only an owner's click applies. A model that moves mail by itself would let a
crafted message steer where it, or other mail, ends up.

## Decision

**Folders are app-only metadata, like pins and snoozes.** They live in
Offtray's store, span every account, converge across the owner's devices and
are invisible to other mail clients. Routing never writes to a provider.

### Folders

- A folder has a name (1 to 64 characters, unique ignoring case), a colour
  index (0 to 7), a position and a **`skipInbox`** setting chosen per folder.
- A conversation is in **at most one** folder (folder semantics, not labels).
- `skipInbox: true`: conversations in the folder leave Offtray's Inbox,
  Unread and Priority views and their counts, and new mail routed there does
  not notify. The mail stays in the provider's inbox; only Offtray's views
  change. `skipInbox: false`: the folder is an extra view, and the Inbox is
  unchanged.
- The folder view lists the conversations in the folder that are not
  snoozed and not only in trash or junk, newest first, with the ordinary
  list filters. Done (archived) conversations stay in their folder.
- Deleting a folder deletes its rules and memberships. Its conversations
  return to the Inbox. No mail is deleted or moved at the provider.
- Bounds: 100 folders, 1,000 rules.

### Membership

- The owner files a conversation with the `set_folder` action (`folderId`,
  or `null` to take it out). It is app-only and undoable, like `pin`.
- Taking a conversation out of a folder by hand records an **opt-out**, so
  rules do not file it again. Filing it by hand replaces the opt-out.
- Membership follows conversation merges: the surviving conversation keeps
  a membership if it has one, otherwise it takes the other's.

### Rules

A rule sends matching new mail to one folder. Kinds:

| kind     | value                                        | matches                            |
| -------- | -------------------------------------------- | ---------------------------------- |
| `sender` | an address, stored lowercased                | the first `From` address, exactly  |
| `domain` | a domain without `@`, stored lowercased      | the `From` domain or any subdomain |
| `topic`  | `newsletter`, `notification`, `mailing_list` | the message's detected topic       |

- A rule applies to one account or to every account (`accountId: null`).
- `(kind, value, accountId)` is unique: one sender routes to one folder.
- **Precedence is by specificity, not order:** `sender`, then `domain` (the
  longest matching domain wins), then `topic`; an account-specific rule beats
  an every-account rule of the same kind and value. There is nothing to
  reorder.
- Rules run **in the same transaction as the sync batch** that inserts a new
  message, so a routed conversation never appears in the Inbox first and
  never triggers a notification it should not. A rule fires only when the
  new message is inbox-placed and its conversation has no membership and no
  opt-out. Flag or label changes, re-syncs of known messages and sent mail
  never route.
- Creating a rule can also file existing inbox conversations
  (`applyToExisting`), with the same conditions, bounded to 5,000
  conversations per request.
- Matching uses only stored, structured values (lowercased address, domain,
  topic enum) through bound parameters and indexes. Rule values are never
  interpreted as patterns.

### Topics

Topics are detected locally and deterministically from headers when a
message is first stored. No model is involved and nothing leaves the host.
Adapters now report four header signals, all untrusted:

- `List-Id` (RFC 2919), `List-Unsubscribe` (RFC 2369) and `List-Post`
  present or absent, `Precedence`, and `Auto-Submitted` (RFC 3834).
- IMAP and Gmail fetch these headers with the metadata they already fetch.
  Microsoft Graph exposes only `unsubscribeEnabled`, so Graph mail can be a
  `newsletter` or (by sender) a `notification`, never a `mailing_list`.

Classification, first match wins:

1. `mailing_list`: `List-Post` present and not `NO`.
2. `notification`: `Auto-Submitted` other than `no`, or a `From` local part
   in a fixed list (`noreply`, `no-reply`, `donotreply`, `do-not-reply`,
   `notifications`, `notification`, `alerts`, `alert`, `mailer-daemon`).
3. `newsletter`: `List-Unsubscribe` present, or `Precedence: bulk`.
4. Otherwise no topic.

The topic is stored per message (`MessageSummary.topic`). Mail stored before
this change has no topic and is never routed by a topic rule.

### Local AI

A new task, `suggest_folder`, asks the model which of the owner's existing
folders fits a conversation. The result is validated against the folder list
(a name that is not an existing folder is dropped) and shown as a
suggestion. The owner applies it with an ordinary click: `set_folder` for the
conversation, or creating a `sender` rule. ADR 0019 stands unchanged: model
output never files, routes or creates anything by itself.

## Consequences

- Works on every provider and every account at once, with no provider writes
  and no new provider capability.
- Folders and routing are invisible in other mail clients, and routed mail
  remains in the provider's inbox. The UI says so where folders are created.
- Folders are included in backups because they are ordinary tables in the
  encrypted store.
- New schema: `folders`, `folder_rules`, `conversation_folders`,
  `messages.topic`, plus the header signals in the adapter contract
  (`ProviderMessageHeaders`, additive, defaulted).
- Mirroring a folder to a provider label or folder is possible later and
  would need its own record.
