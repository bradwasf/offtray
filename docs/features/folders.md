# Folders and routing rules

Offtray folders are your own folders for sorting conversations, across every
account at once. Rules can file new mail into them by itself: everything from
one sender or one domain, or everything of a kind such as newsletters.

Folders exist **only in Offtray**. They are stored on your Offtray server,
like pins and snoozes, and every device signed in to that server sees the
same folders. Your mail provider and your other mail apps never see them.

Status: the server side is implemented and tested against synthetic mail and
the provider fakes. It has not been tested against real accounts.

## What a folder is

- A name (1 to 64 characters, unique ignoring case), one of eight colours
  and a position in the list. You can have up to 100 folders.
- A conversation is in **at most one** folder. Filing it in another moves
  it.
- A folder spans all your accounts. A rule can still be limited to one
  account (see below).
- The folder view lists the conversations in the folder, newest first, the
  same way the Inbox lists them. Snoozed conversations reappear when the
  snooze ends. Conversations that are only in trash or junk are not listed.
  Done (archived) conversations stay in their folder.

## Skip the Inbox

Each folder has a **Skip the Inbox** setting (`skipInbox`):

- **On**: conversations in the folder leave Offtray's Inbox, Unread and
  Priority views and their counts. New mail that a rule files there does not
  notify you, neither in the Mac app nor through Web Push. Read it when you
  open the folder.
- **Off**: the folder is an extra view. The Inbox, counts and notifications
  are unchanged.

You can change the setting at any time. It applies at once to everything in
the folder.

## Nothing changes at your provider

Filing and routing never write to your mail provider:

- Mail filed into a folder **stays in the provider's inbox**. In Gmail's
  website, Outlook, Apple Mail or any other app it looks exactly as before.
  "Skip the Inbox" only changes Offtray's views.
- Deleting a folder deletes the folder, its rules and the record of what was
  in it. Its conversations return to the Offtray Inbox. No mail is deleted
  or moved anywhere.
- Archiving, deleting or labelling a conversation in Offtray still works as
  usual and does reach the provider. That is a separate action from filing.

## Filing by hand

Choose a folder for a conversation to file it, or take it out of its folder.
Both are undoable like a pin.

Taking a conversation out of a folder by hand also tells the rules to leave
it alone: new mail in that conversation is not filed again. Filing it by hand
later replaces that choice.

## Rules

A rule files matching **new** mail into one folder. Three kinds:

| Kind   | You enter                                 | It matches                                                  |
| ------ | ----------------------------------------- | ----------------------------------------------------------- |
| Sender | an email address                          | mail whose first From address is exactly that address       |
| Domain | a domain such as `example.org`, without @ | mail from that domain or any subdomain (`news.example.org`) |
| Topic  | Newsletter, Notification or Mailing list  | mail whose detected topic is that topic (see below)         |

- Addresses and domains are compared ignoring case. They are plain values,
  never patterns: `*`, `%` and `_` are not wildcards and are refused in
  domains.
- A rule applies to every account, or to one account you choose.
- One sender, domain or topic can route to only one folder per account
  choice. Creating a second rule for the same value is refused with a
  conflict.
- You can have up to 1,000 rules.

### Which rule wins

There is nothing to reorder. The most specific rule wins:

1. a **sender** rule;
2. then a **domain** rule, and the longest matching domain wins
   (`billing.example.org` before `example.org`);
3. then a **topic** rule.

For the same kind and value, a rule for that account beats a rule for every
account.

### When rules run

Rules run when new mail is first stored, in the same step that stores it.
Routed mail therefore never shows up in the Inbox first, and never notifies
when its folder skips the Inbox. A rule files a conversation only when:

- the new message is in the inbox at the provider;
- the conversation is not in a folder yet; and
- you have not taken the conversation out of a folder by hand.

Rules do not run for mail you sent, for changes to read state, stars or
labels, or for mail Offtray already had.

When you create a rule you can also choose to file **existing** inbox
conversations that match, with the same conditions. At most 5,000
conversations are filed, newest first; older matches stay in the Inbox.

Deleting a rule stops it from filing new mail. Conversations it already
filed stay where they are.

## Topics

Offtray detects a topic for each new message on your server, from its
headers. No AI model is involved and nothing leaves the server. The first
match wins:

1. **Mailing list**: the message has a `List-Post` header that is not `NO`.
2. **Notification**: an `Auto-Submitted` header other than `no`, or a sender
   address whose part before `@` is exactly one of `noreply`, `no-reply`,
   `donotreply`, `do-not-reply`, `notifications`, `notification`, `alerts`,
   `alert` or `mailer-daemon`.
3. **Newsletter**: a `List-Unsubscribe` header, or `Precedence: bulk`.
4. Otherwise, no topic.

Headers are written by whoever sent the mail, so a topic is a hint, not a
guarantee. A sender can mark ordinary mail as a newsletter, or leave the
headers off.

What each provider gives Offtray to work with:

| Provider             | Signals available                                                                        | Topics possible                                                        |
| -------------------- | ---------------------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| IMAP (incl. presets) | `List-Id`, `List-Unsubscribe`, `List-Post`, `Precedence`, `Auto-Submitted`, From address | all three                                                              |
| Gmail                | the same headers, fetched with the message metadata                                      | all three                                                              |
| Microsoft (Graph)    | only "unsubscribe enabled" and the From address; Graph does not report the other headers | Newsletter, and Notification by sender address; **never Mailing list** |

Mail stored before this version has no topic, and topic rules never file it,
including with "file existing conversations". Sender and domain rules do
match older mail.

## Local AI

With [local AI](local-ai.md) turned on, **Suggest folder** asks the model
which of your folders fits a conversation. It is only a suggestion: you file
the conversation, or create a sender rule from it, yourself. The model never
files, routes or creates anything, and an answer that is not one of your
folder names is dropped.

## Backups

Folders, rules and what is filed where are part of Offtray's encrypted
database, so they are in every backup and come back with a restore.

Design record: [ADR 0025](../architecture/adr/0025-app-only-folders-and-routing.md).
