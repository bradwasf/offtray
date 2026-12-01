# First run: claiming the server and adding devices

A new Offtray server belongs to nobody until someone proves they can see its
console. There is no default password and no "first visitor wins".

## 1. Claim it with the console code

Start the server. While it is unclaimed it prints, on its own console:

```text
  Owner setup code: XXXX-XXXX-XXXX-XXXX-XXXX

  Open the web interface and enter this code to become the owner of this server.
  It works once and expires in 24 hours (`offtray-server setup-code` prints a new one).
```

Open the server's address and enter the code. On the same machine that is
<http://127.0.0.1:8484>. If you want the very first sign-in to happen from
another device through an HTTPS origin, register that origin at start
(`--origin`, `--relying-party-id`; see [remote access](remote-access.md)).

Facts about the setup code:

- 20 characters (100 bits), single use, valid 24 hours.
- Burned after 10 wrong attempts; `offtray-server setup-code` prints a new
  one (the old one stops working).
- Case and dashes do not matter; `O` is read as `0`, `I` and `L` as `1`.
- It is only ever printed to the console, never sent to a network client.
- Once the server is claimed, setup codes are never accepted again.

The desktop app in host mode skips this step: the app proves local presence
through its private pipe.

## 2. Secure your access

The setup screens continue with **Secure your access**:

- **Recovery codes.** You receive 10 codes, shown **once**. Store them offline
  (a password manager or paper). Each works once and signs in one device.
  They are stored on the server only as hashes. Regenerating them (Settings,
  requires a recent sign-in) invalidates the previous set.
- **Passkeys**, when available. Passkeys work only when you reach the server
  through a registered **HTTPS** origin with a relying-party ID (they are not
  offered on `http://127.0.0.1`). They work in ordinary browsers on such an
  origin. Inside the desktop app's webview they are untested and not expected
  to work for self-hosted domains; use pairing codes there.

## 3. Add other devices

Ways for another device to sign in:

| Method            | How                                                                                           | Limits                                                                         |
| ----------------- | --------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------ |
| **Pairing code**  | On a signed-in device, create one (Settings > Devices & security); enter it on the new device | 12 characters, 10 minutes, one active at a time, burned after 5 wrong attempts |
| **Passkey**       | Register a passkey on the new device after signing in once, then use it from then on          | Registered HTTPS origin with a relying-party ID only                           |
| **Recovery code** | Enter one unused recovery code                                                                | Single use; consumes one of your codes                                         |

Every sign-in creates a new session: valid up to 30 days, ends after 7 days
without use, and can be revoked from the devices list in Settings.

Sensitive changes (registered origins, recovery codes, deleting a passkey,
removing an account) also require a **recent sign-in**: a browser session
younger than 60 minutes, or the desktop app's session. Otherwise the server
asks you to sign out and in again.

## 4. Add your mail

See [providers](../providers/README.md).

## Locked out

If you have no signed-in device, no usable passkey and no recovery code, but
you can run commands on the server machine:

```sh
offtray-server setup-code            # add --data-dir DIR or --config FILE if not the default
```

After the server has been claimed this prints a **pairing code** (valid 10
minutes) that signs in one device. It works while the server is running.
Then, from that device, create new recovery codes and revoke sessions you no
longer recognise.

If you have lost the console as well (for example the server machine is gone),
nobody can sign in, by design. Your mail is still at your providers; set up a
new server, or restore a backup on a new machine if you have the keys (see
[backups and restore](server.md) and
[incident response](../security/incident-response.md)).

Things that look like lock-outs but are not:

- A pairing or setup code that suddenly stops working after wrong attempts was
  burned on purpose (anyone guessing burns it). Create a new one.
- Passkeys disappear after the relying-party ID changes: changing it deletes
  passkeys registered under the old ID. Sign in with a pairing or recovery
  code and register new ones.
- On a headless server you cannot delete your last passkey when no unused
  recovery code is left; generate recovery codes first.
