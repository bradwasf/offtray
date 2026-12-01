# Incident response

What to do when something is lost or compromised. Act in the order given:
first cut off access at the source of truth (your mail provider), then clean
up Offtray.

## A provider app password or OAuth token is compromised

Signs: the provider reports sign-ins you do not recognise; mail you did not
send; a leaked `secrets.json` together with its key, or a leaked Keychain
export.

1. **At the provider**, revoke the credential:
   - iCloud: account.apple.com > Sign-In and Security > App-Specific
     Passwords > Remove (or Revoke All).
   - Fastmail, Yahoo, Zoho, GMX, mail.com: delete the app password in the
     account's security settings, or change the password if no app password
     was used.
   - Gmail: Google Account > Security > Third-party apps, remove your OAuth
     app; consider deleting and recreating the OAuth client in your Google
     Cloud project if its secret leaked.
2. Review the provider's security activity, forwarding rules and filters for
   changes you did not make.
3. In Offtray, the account switches to "needs re-authentication". Create a new
   app password (or sign in to Gmail again) and enter it.
4. Work out how it leaked. If the server host or the keys were exposed, also
   follow "The server host is compromised" below.

## A device is lost or stolen

1. From another signed-in device: Settings > Devices & security, **revoke**
   the lost device's session. If you are unsure which it is, revoke all other
   sessions.
2. If the device held a passkey for Offtray, delete that passkey in Settings
   (a recent sign-in is required).
3. If you no longer have any signed-in device, use a recovery code, or run
   `offtray-server setup-code` on the server's console for a pairing code
   ([first run](../self-hosting/first-run.md)), then revoke.
4. If recovery codes were stored on the device, regenerate them (this
   invalidates the old set).
5. The device's own operating-system protections (passcode, disk encryption,
   remote wipe) matter too: a browser session (its cookie plus the session
   token the browser stores for that origin) survives until it is revoked or
   expires (7 days idle, 30 days at most).

Revoking a session works from any signed-in device. Deleting a passkey,
regenerating recovery codes and creating a pairing code need a sign-in from
the last 60 minutes on the device you use; if you are asked to
sign out and sign in again, do that first (a console pairing code counts as a
fresh sign-in).

## The server host is compromised

Treat everything on it as exposed: mail copies, keys, provider credentials,
session material. Encryption at rest does not help against code that ran on
the host.

1. Disconnect it from the network (and remove it from your tailnet in the
   Tailscale admin console, if you use Tailscale).
2. **Revoke every provider credential** Offtray held, as above, from a
   different, trusted device. Check each provider's activity, forwarding rules
   and filters.
3. Do not reuse the installation: its keys must be considered known. Wipe or
   rebuild the host.
4. Set up a new installation with new keys (`offtray-server init`), claim it,
   register origins again, and add accounts with **new** credentials. Mail
   syncs from the providers.
5. Restoring a backup from before the compromise brings back app-local data
   (local drafts, pins, snoozes), but the backup opens only with the old keys,
   which you must now treat as exposed. Prefer a fresh installation; if you do
   restore, do it on a clean host and replace credentials anyway.
6. If `setup-code.txt` existed in the data directory, treat the code in it as
   known; on a fresh installation it does not matter.
7. If the compromise came through Offtray itself, please report it
   ([`SECURITY.md`](../../SECURITY.md)).

## The server host fails (disk, hardware) without compromise

1. Your mail is at your providers; nothing there is lost.
2. On a new or repaired host, build and install `offtray-server`.
3. If you have a backup **and** its keys: check it with
   `offtray-server doctor --backup DIR`, restore it as described in
   [`server.md`](../self-hosting/server.md) (restore section), then re-enter
   provider credentials if you did not back them up separately (backups do
   not contain them).
4. Without a backup or without the keys: create a new installation and add
   your accounts again. App-local data (unsent local drafts, pins, snoozes,
   priorities) is lost.
5. Sends that were in flight when the host failed may show as "delivery
   uncertain" after a restore; check your provider's Sent folder, then choose
   **It was sent** or **Restore draft**. Offtray never retries them
   automatically.

## Keys are lost but the host is fine

Without the database key and blob key, the store cannot be opened. Stop the
server, move the data directory aside, run `offtray-server init` for a new
installation, and add your accounts again. Do not try to "repair" the
encryption; there is no way around it.

## A setup or pairing code was exposed

Setup codes stop working once the server is claimed. A pairing code works once
for 10 minutes; if it may have been used by someone else, check the device
list in Settings > Devices & security and revoke unknown sessions.
