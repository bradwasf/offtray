# Troubleshooting

Start with:

```sh
offtray-server doctor            # add --data-dir DIR or --config FILE if not the default
```

It checks permissions, keys, database encryption and integrity, the secret
store, the listen address, TLS files and configured origins, and never prints
secrets. `offtray-server doctor --backup DIR` also checks a backup. When you ask for help, share its output with paths and names
replaced by placeholders, never mail content, addresses or logs with content.

## Building

| Symptom                                                        | What to do                                                                                                                           |
| -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| The page says the web UI was not bundled                       | Build with `make server` (it builds the UI first), or build the UI before `cargo build`                                              |
| `pnpm: command not found`                                      | Run `make setup` (it installs the pinned pnpm under `target/`), or `corepack enable` and `pnpm install`                              |
| `make server` fails with a build-path finding                  | The binary still contains your home directory, user name or the repository path; report it (with the paths replaced by placeholders) |
| A Rust version error                                           | Use rustup; `rust-toolchain.toml` selects the pinned toolchain automatically                                                         |
| IMAP adapter tests fail to start the fakes                     | They need Node 24 and `pnpm install`; or set `OFFTRAY_SKIP_PROTOCOL_TESTS=1` to skip them visibly                                    |
| On macOS the database reports `openssl` as its crypto provider | `OPENSSL_DIR` or `OPENSSL_LIB_DIR` was set during the build; unset them and rebuild (CommonCrypto is expected)                       |

## Starting the server

| Symptom                                        | What to do                                                                                                                                                              |
| ---------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `init` refuses to run                          | It never overwrites: a configuration, non-empty data directory, key files or Keychain items already exist. Use the existing installation or choose another `--data-dir` |
| The port is in use                             | Another process (or another Offtray) uses 8484: `--listen 127.0.0.1:<port>`                                                                                             |
| A non-loopback `--listen` is refused           | Add `--allow-non-loopback` (and read [remote access](../self-hosting/remote-access.md) first)                                                                           |
| "The key file ... is missing"                  | Restore the key directory from your key backup. Without the keys the data cannot be read                                                                                |
| Database key rejected / wrong key              | The keys do not belong to this data directory (for example a different Keychain service or key directory). The file is left untouched                                   |
| Plaintext database refused                     | A file that is not an encrypted Offtray store sits at `mail.db`; Offtray will not open it                                                                               |
| A newer schema is refused after a downgrade    | Downgrades need a backup from before the upgrade ([server](../self-hosting/server.md))                                                                                  |
| macOS asks for Keychain access after a rebuild | Expected for a rebuilt, ad hoc signed binary; allow it for your own build                                                                                               |
| No setup code in the log                       | Without a terminal the code is not printed: it is in `setup-code.txt` in the data directory (0600), and the log shows that path                                         |
| A connection was closed while others were busy | Connection caps (256 total, 64 per client address): the server closes the oldest connection that never signed in to make room                                           |

## Signing in

| Symptom                                                                                                                     | What to do                                                                                                                                                                                           |
| --------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Lost the setup code                                                                                                         | `offtray-server setup-code` gives a new one (the old one stops working); without a terminal, look in `setup-code.txt`                                                                                |
| The code stopped working                                                                                                    | It expired (setup 24 h, pairing 10 min), was used, or was replaced by a newer one. Wrong guesses do not burn codes. Create a new one                                                                 |
| `429` / a countdown after wrong codes                                                                                       | Rate limit; wait the indicated time. The code itself still works until it expires                                                                                                                    |
| Signed out after clearing site data, although the cookie is there                                                           | The browser also needs its stored session token; sign in again                                                                                                                                       |
| Passkeys are not offered                                                                                                    | Passkeys need a registered HTTPS origin and relying-party ID; they are never offered on `http://127.0.0.1`                                                                                           |
| Passkey fails inside the desktop app                                                                                        | Expected for self-hosted domains; use a pairing code                                                                                                                                                 |
| Passkeys disappeared                                                                                                        | The relying-party ID was changed; that deletes passkeys registered under the old one                                                                                                                 |
| "Sign out and sign in again" when changing hosting, recovery codes, passkeys, re-authorising an account, or adding a device | These need a sign-in younger than 60 minutes on this browser. A device signed in with a pairing code keeps the sign-in time of the device that made the code; a console pairing code counts as fresh |
| Locked out entirely                                                                                                         | `offtray-server setup-code` on the server's console prints a pairing code ([first run](../self-hosting/first-run.md))                                                                                |

## Reaching the server from another device

| Symptom                                    | What to do                                                                                                                       |
| ------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------- |
| `403` from another device                  | The address is not a registered origin, or differs in any detail (scheme, host, port). Register it exactly in Settings > Hosting |
| `403 origin_rejected`                      | A proxy changed or dropped the `Origin` header; forward it unchanged                                                             |
| Live updates do not arrive through a proxy | The proxy buffers `/api/v1/events`; turn buffering off for it                                                                    |
| Tailscale address does not load            | Check `tailscale serve status`, that HTTPS certificates are enabled for the tailnet, and that the device is on the same tailnet  |
| Desktop app: "not HTTPS"                   | Client mode accepts `http://` only for loopback addresses                                                                        |
| Desktop app: certificate error             | Certificate errors cannot be bypassed. Fix the certificate (or install your private CA in Keychain Access)                       |

## Mail accounts

| Symptom                                                           | What to do                                                                                                                                                                                                                                                                       |
| ----------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Connection test fails at a TLS step                               | The server's certificate is invalid for its name, expired, or from a private CA (add it as the account's extra CA). Offtray never skips verification                                                                                                                             |
| `policy:` error for a custom host                                 | The host resolves to a private or reserved address, or the port is non-standard: approve the private network explicitly if it is your own server                                                                                                                                 |
| Sign-in fails with a provider preset                              | Use an app-specific password where the preset says so, not your account password; check that IMAP is enabled at the provider (GMX, mail.com, Zoho)                                                                                                                               |
| Account shows "needs re-authentication"                           | The provider refused the saved sign-in: a revoked or changed password, an expired grant, or a restore. Use **Re-authorise** in Settings > Accounts; it keeps the account's local data                                                                                            |
| Gmail sign-in fails or expires after a week                       | See the token table in [Gmail](../providers/gmail.md): Testing-mode apps expire after 7 days; the Gmail API must be enabled in your project                                                                                                                                      |
| iCloud sign-in fails                                              | Use an app-specific password. When you did not type a user name, Offtray tries the name part, then the full address, once each, and stops ([iCloud](../providers/icloud.md))                                                                                                     |
| Done or Move is unavailable                                       | The account lacks the capability (no Archive folder, or no MOVE/UIDPLUS). Offtray will not substitute a destructive operation                                                                                                                                                    |
| "Delivery uncertain" (outbox panel in Drafts, Scheduled and Sent) | The connection was lost after the message was handed over, so the provider may have it. Offtray never retries it. Check your Sent folder (or ask the recipients), then choose **It was sent** or **Restore draft** (which lets you send it again, knowingly risking a duplicate) |
| A scheduled message was held                                      | Its time passed more than 15 minutes ago while the server was off. Choose **Send now** or **Restore draft**; nothing is sent automatically                                                                                                                                       |
| Composer says "Couldn’t save to provider (retrying)"              | The draft is safe on this server; copying it to your provider’s Drafts failed (offline, signed out, or the provider refused) and is retried with backoff. Check the account’s status in Settings; the next edit also tries again                                                 |
| Composer says "Conflict: kept both versions"                      | The draft was changed in another mail app while you had unsaved edits here. Nothing was overwritten: the other version is a separate draft in Drafts. Keep the one you want and discard the other                                                                                |
| Drafts say "Draft saved on this server" only                      | The account cannot keep drafts at the provider safely (an IMAP server without UIDPLUS, or no Drafts folder), so drafts stay on this server and are not visible in other mail apps                                                                                                |
| Search misses old mail                                            | The first sync covers 90 days, then older mail is fetched; search covers local mail only and shows its coverage                                                                                                                                                                  |

Still stuck: open an issue with synthetic details only. Security problems go
through [`SECURITY.md`](../../SECURITY.md), not issues.
