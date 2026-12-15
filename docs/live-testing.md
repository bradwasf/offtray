# Live checks for the owner

Start with the Mac checks and the providers you want to support at launch.
The other sections cover optional features, other devices and publication.
Automated checks use synthetic mail. They cannot establish that a real
provider accepts an account or that a physical device receives a notification.

When a check passes, record it in
[`acceptance-matrix.md`](acceptance-matrix.md) (date, environment, what was
seen) and, for a provider, move its status in
[`providers/README.md`](providers/README.md) to `live-tested`. Record outcomes
only: never paste mail, addresses, tokens, hostnames or screenshots of a real
mailbox into the repository.

Use dedicated test accounts, not your everyday mailbox, until a provider has
passed.

## 1. Server and desktop on your Mac

Prerequisite for everything else.

1. [Install with Homebrew](getting-started/desktop-app.md#install-with-homebrew)
   on a clean Apple Silicon Mac. Launch from Finder, choose This Mac and
   check Settings › Devices. Host mode signs in automatically.
2. Quit, upgrade and relaunch from the same shortcut. Verify the existing
   test mailbox opens, Keychain access works and login settings survive.
   Test removal after the other checks. On a standalone server, claim with
   the setup code and try a passkey over private HTTPS.
3. The person-only desktop checks in
   [`apps/desktop/README.md`](../apps/desktop/README.md#what-automation-verifies-and-what-it-does-not):
   window drags, native menus, notifications, launch at login, client mode
   over HTTPS.

## 2. Mail providers

For each, add the account in the UI, let it sync, then try: read, mark
read/unread, flag, archive, move, delete to Trash, search, send to yourself,
reply, a draft saved here and edited elsewhere (and the reverse), and an
attachment.

| Provider                   | What you need first                                        | Guide                                                                                            |
| -------------------------- | ---------------------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| Gmail / Google Workspace   | Your own Google OAuth client (Desktop or Web)              | [`providers/gmail.md`](providers/gmail.md#bring-your-own-google-oauth-client)                    |
| Outlook.com, Microsoft 365 | Your own Entra app registration (public client, no secret) | [`providers/microsoft.md`](providers/microsoft.md)                                               |
| iCloud Mail                | An app-specific password                                   | [`providers/icloud.md`](providers/icloud.md)                                                     |
| Fastmail                   | An app password                                            | [`providers/fastmail.md`](providers/fastmail.md)                                                 |
| Yahoo Mail                 | An app password                                            | [`providers/yahoo.md`](providers/yahoo.md)                                                       |
| Zoho, GMX, mail.com        | App password or password (IMAP enabled in their settings)  | [`providers/zoho.md`](providers/zoho.md), [`providers/gmx-mailcom.md`](providers/gmx-mailcom.md) |
| Provider drafts            | Gmail and an IMAP account with UIDPLUS                     | [ADR 0023, Verification](architecture/adr/0023-provider-draft-sync.md#verification)              |

Microsoft-specific points to watch (not verifiable against the fake): a draft
deleted after it was sent elsewhere is kept (Graph honours `If-Match`), a
`Bcc` recipient is not visible to the To and Cc recipients, and a deleted
draft lands in Recoverable Items on an Outlook.com account.

### Microsoft checks

1. Register an app using the [Microsoft guide](providers/microsoft.md) (personal account: "Personal Microsoft
   accounts only"; redirect `http://127.0.0.1/api/v1/oauth/callback` added
   through the manifest).
2. Start the server (or the desktop app) and open **Settings > Accounts >
   Add account > Outlook.com / Microsoft 365**. Check the redirect URI shown
   matches what you registered, paste the client ID, choose the account
   types, **Continue**, then **Open Microsoft sign-in**.
3. Sign in and accept. Confirm the address shown, add the account.
4. Within a few minutes the Inbox, Sent Items, Drafts and Archive appear and
   recent mail is listed. Open a message (body and attachments render).
5. From another client (Outlook on the web), move a message, flag one and
   create a folder; confirm Offtray follows on the next sync.
6. In Offtray: mark read/unread, star, Done (moves to Archive), trash (check
   Outlook on the web: it is in **Deleted Items**, not gone), spam, restore.
7. Send a message to another mailbox you control; confirm it arrives once and
   appears in Sent Items.
8. Remove the account in Offtray; then remove the app at
   <https://account.live.com/consent/Manage> and confirm a re-added account
   asks for consent again.
9. Repeat 1 to 7 with a work or school (Microsoft 365) test tenant, including
   a tenant that requires admin consent.

Record the date, account type, and anything that differed in
`docs/acceptance-matrix.md`, and change the preset status in
`crates/offtray-provider-graph/src/factory.rs` only after that.

## 3. Phone and tablet

Needs the server reachable over HTTPS from the device, for example with
Tailscale Serve ([`self-hosting/remote-access.md`](self-hosting/remote-access.md)).

1. Install the web app on an iPhone and an iPad:
   [`getting-started/pwa.md`](getting-started/pwa.md#checks-on-real-devices-not-run-yet).
2. Push notifications on those devices:
   [`features/notifications.md`](features/notifications.md#owner-checklist-real-devices).

## 4. Optional local AI

Done on 2026-12-14 with Ollama 0.40.22 and `qwen2.5:1.5b` in Docker on the
development Mac (recorded in the acceptance matrix). Repeat it with the model
you intend to use, and once with the desktop app's bundled server:
[`features/local-ai.md`](features/local-ai.md#verifying-with-a-real-model).

## 5. Other hosts

- Linux with systemd: [`self-hosting/linux.md`](self-hosting/linux.md), then
  `offtray-server healthcheck`, `offtray-server doctor` and
  `systemd-analyze security offtray.service`.
- Container (Docker Engine 28 or later, or Podman): build the image and run
  `deploy/container/smoke-test.sh`, see
  [`self-hosting/container.md`](self-hosting/container.md#check-a-host-the-smoke-test).
  The image has been built and smoke-tested in Docker Desktop on a Mac
  (2026-12-14) and on Ubuntu 24.04 runners for both architectures.
- Backups: take a backup to a recipient key (`offtray-server backup-key`,
  then `backup --recipient`) and restore it on a second machine
  ([`self-hosting/server.md`](self-hosting/server.md)). A restore signs
  every device out. The macOS to Linux container test restored two demo
  accounts and 202 messages on one physical machine.

## 6. Publishing

These change what the public sees; do them when you decide to.

- [Publish the website](development/website.md#deploying-to-cloudflare)
  from `main` after updates to the site or its source documents.
- The Homebrew formula is on the default branch. Repeat the
  [formula checks](development/README.md#homebrew-packaging) for each update.
- For optional prebuilt downloads, create the project signing key and add it to the
  `release` environment
  ([`security/verifying-releases.md`](security/verifying-releases.md#for-the-maintainer-setting-up-signing)).
- Signed, notarized macOS builds need an Apple Developer ID and an App Store
  Connect API key in the `release` environment
  ([`apps/desktop/README.md`](../apps/desktop/README.md#packaging-and-signing)).
- Confirm CI and Security pass on the pull request, including the Linux
  deployment jobs. Then restore the required checks on `main`.
