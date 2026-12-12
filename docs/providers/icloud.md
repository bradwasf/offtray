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
syncing it (other accounts are unaffected). Create a new app-specific
password and enter it with **Re-authorise** in Settings > Accounts; the
account keeps its local data.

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

## User names

Apple's [settings page](https://support.apple.com/en-us/102525) (read
2026-11-30) gives different user names for the two servers:

- IMAP: usually just the name part of your iCloud Mail address (for
  `name@example.com` that would be `name`); if that does not work, the full
  address.
- SMTP: the full iCloud Mail address.

(Apple's page illustrates this with an example address; it is paraphrased
here because the repository uses reserved example domains only.)

Offtray follows that without guessing which form your account needs:

1. The add-account form asks only for your iCloud Mail address and the
   app-specific password. It shows the user names it will use: the part
   before the `@` for IMAP (with the full address as the one alternative) and
   the full address for SMTP. You can change either under **Advanced: user
   names**.
2. When you have not typed an IMAP user name, Offtray signs in to IMAP with
   the name part. Only if iCloud rejects that sign-in as a wrong user name or
   password does it try **once** more with the full address. It never tries
   more than these two, to avoid locking your account. Other failures (no
   connection, TLS, timeouts) are not retried.
3. The connection test says which form worked ("the name part of your email
   address" or "your full email address"), and the form that worked is stored
   with the account, so later connections use it directly. If both are
   rejected, you get one error saying so; check the app-specific password.
4. A user name you type under Advanced is used exactly as typed and never
   retried with another form.

This behaviour is tested against local protocol fakes (a server that accepts
only the name part, one that accepts only the full address, one that accepts
neither, and an SMTP server that checks the separate user name). It has **not
been tested against iCloud itself.**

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
