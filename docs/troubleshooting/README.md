# Troubleshooting

Start with:

```sh
offtray-server doctor            # add --data-dir DIR or --config FILE if not the default
```

It checks permissions, keys, database encryption and integrity, the secret
store, the listen address, TLS files and configured origins, and never prints
secrets. When you ask for help, share its output with paths and names
replaced by placeholders, never mail content, addresses or logs with content.

## Building

| Symptom                                                        | What to do                                                                                                     |
| -------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| The page says the web UI was not bundled                       | Build the UI first (`corepack pnpm --filter @offtray/web build`), then rebuild the server                      |
| `pnpm: command not found`                                      | `corepack enable` (Node 24 ships Corepack), then `pnpm install`                                                |
| A Rust version error                                           | Use rustup; `rust-toolchain.toml` selects the pinned toolchain automatically                                   |
| IMAP adapter tests fail to start the fakes                     | They need Node 24 and `pnpm install`; or set `OFFTRAY_SKIP_PROTOCOL_TESTS=1` to skip them visibly              |
| On macOS the database reports `openssl` as its crypto provider | `OPENSSL_DIR` or `OPENSSL_LIB_DIR` was set during the build; unset them and rebuild (CommonCrypto is expected) |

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

## Signing in

| Symptom                                                         | What to do                                                                                                            |
| --------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| Lost the setup code                                             | `offtray-server setup-code` prints a new one (the old one stops working)                                              |
| The code stopped working                                        | Codes are burned after too many wrong attempts and expire (setup 24 h, pairing 10 min). Create a new one              |
| `429` / "try again later"                                       | Rate limit; wait the indicated time                                                                                   |
| Passkeys are not offered                                        | Passkeys need a registered HTTPS origin and relying-party ID; they are never offered on `http://127.0.0.1`            |
| Passkey fails inside the desktop app                            | Expected for self-hosted domains; use a pairing code                                                                  |
| Passkeys disappeared                                            | The relying-party ID was changed; that deletes passkeys registered under the old one                                  |
| "Sign out and in again" when changing hosting or recovery codes | Sensitive changes need a sign-in younger than 60 minutes                                                              |
| Locked out entirely                                             | `offtray-server setup-code` on the server's console prints a pairing code ([first run](../self-hosting/first-run.md)) |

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

| Symptom                                 | What to do                                                                                                                                           |
| --------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| Connection test fails at a TLS step     | The server's certificate is invalid for its name, expired, or from a private CA (add it as the account's extra CA). Offtray never skips verification |
| `policy:` error for a custom host       | The host resolves to a private or reserved address, or the port is non-standard: approve the private network explicitly if it is your own server     |
| Sign-in fails with a provider preset    | Use an app-specific password where the preset says so, not your account password; check that IMAP is enabled at the provider (GMX, mail.com, Zoho)   |
| Account shows "needs re-authentication" | The password was revoked or changed at the provider; enter a new one                                                                                 |
| Gmail cannot be added                   | Expected today: the Gmail adapter is not yet composed into the server ([Gmail](../providers/gmail.md))                                               |
| Done or Move is unavailable             | The account lacks the capability (no Archive folder, or no MOVE/UIDPLUS). Offtray will not substitute a destructive operation                        |
| A sent message shows `unknown`          | The connection was lost after the message was handed over. Check the provider's Sent folder; Offtray never retries it automatically                  |
| Search misses old mail                  | The first sync covers 90 days, then older mail is fetched; search covers local mail only and shows its coverage                                      |

Still stuck: open an issue with synthetic details only. Security problems go
through [`SECURITY.md`](../../SECURITY.md), not issues.
