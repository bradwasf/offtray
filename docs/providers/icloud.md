# iCloud Mail

**Status:** `implemented` (IMAP/SMTP preset `icloud`). Not tested against
iCloud; the adapter is fixture-tested against protocol fakes.

| Setting            | Value (from the preset)                                                                 |
| ------------------ | --------------------------------------------------------------------------------------- |
| IMAP               | `imap.mail.me.com`, port 993, TLS                                                       |
| SMTP               | `smtp.mail.me.com`, port 587, STARTTLS                                                  |
| Sign-in            | an **app-specific password**                                                            |
| Domains recognised | `icloud.com`, `me.com`, `mac.com`                                                       |
| Source             | [Apple: Mail server settings for email clients](https://support.apple.com/en-us/102525) |

## Use an app-specific password, never your Apple Account password

iCloud Mail does not accept your Apple Account password from other mail apps,
and you should never give it to one. Create an app-specific password as Apple
describes in
[Sign in to apps with your Apple Account using app-specific passwords](https://support.apple.com/en-us/102654)
(consulted 2026-11-30):

1. Sign in at account.apple.com.
2. In **Sign-In and Security**, select **App-Specific Passwords**.
3. Select **Generate an app-specific password** and follow the steps. Name it
   so you recognise it later, for example "Offtray".

Apple requires two-factor authentication for app-specific passwords and
allows up to 25 active ones. You can revoke one at any time on the same page;
Offtray then marks the account as needing re-authentication and stops
syncing it (other accounts are unaffected).

Enter the app-specific password in Offtray's add-account form. It is stored
only in the secret store (Keychain or encrypted `secrets.json`), never in the
database.

## Advanced Data Protection stays on

Keep Advanced Data Protection on if you use it. Offtray does not need it off.
For context, Apple documents that iCloud Mail is not end-to-end encrypted even
with Advanced Data Protection, "because of the need to interoperate with the
global email system"
([iCloud data security overview](https://support.apple.com/en-us/102651)), so
IMAP access works either way.

## User name

The preset tells you to use your full iCloud Mail address as the user name,
and Offtray uses one user name for both IMAP and SMTP. Apple's page says the
IMAP user name is usually the part before the `@` (trying the full address if
that fails), and that SMTP uses the full address. Which form iCloud's IMAP
server accepts with the full address has **not been verified** against the
live service.

## Hide My Email

Offtray's IMAP/SMTP adapter has one sending identity: the account's address.
It cannot send from a Hide My Email address. Mail that arrives through a Hide
My Email address syncs like any other mail, but a reply written in Offtray is
sent from your account address, which reveals it to the recipient. Apple's own
apps can reply from the Hide My Email address
([iCloud User Guide: Hide My Email](https://support.apple.com/guide/icloud/mmca4d729d79/icloud));
use them when that matters.

## Notes

- Sent mail: the preset does not assume iCloud saves a copy of messages sent
  over SMTP, so Offtray appends one to Sent itself.
- Your iCloud password, two-factor settings and Advanced Data Protection are
  never changed by Offtray, and no Offtray document will ask you to change
  them.
