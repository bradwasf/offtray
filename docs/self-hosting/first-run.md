# First run: claiming the server and adding devices

A new Offtray server belongs to nobody until someone proves they can see its
console. There is no default password and no "first visitor wins".

## 1. Claim it with the console code

Start the server. While it is unclaimed it mints an owner setup code and
gives it **only to its own console**:

- **On a terminal**, it prints:

  ```text
    Owner setup code: XXXX-XXXX-XXXX-XXXX-XXXX

    Open the web interface and enter this code to become the owner of this server.
    It works once and expires in 24 hours (`offtray-server setup-code` prints a new one).
  ```

- **Without a terminal** (a service manager, a log file: logs may be readable
  by other accounts), the code is **not** printed. It is written to
  `setup-code.txt` in the data directory (mode 0600, readable only by the
  server's user), and only that path is printed. The file is replaced at
  every start and deleted once the code was used.

Open the server's address and enter the code. On the same machine that is
<http://127.0.0.1:8484>. If you want the very first sign-in to happen from
another device through an HTTPS origin, register that origin at start
(`--origin`, `--relying-party-id`; see [remote access](remote-access.md)).

![The "Claim this server" step of first-run setup, dark theme](../assets/screenshots/setup-claim-dark.png)

Facts about the setup code:

- 20 characters (100 bits), single use, valid 24 hours.
  `offtray-server setup-code` prints a new one (the old one stops working).
- Wrong guesses do **not** burn the code. Guessing is limited by rate limits
  instead: the global sign-in budget allows 20 attempts, then one every
  15 seconds, so 24 hours allow about 5,780 guesses against 2^100 values.
- Case and dashes do not matter; `O` is read as `0`, `I` and `L` as `1`.
- It is never sent to a network client.
- Once the server is claimed, setup codes are never accepted again.

(The claim screen still says the code is "printed in the terminal"; when the
server has no terminal, look in `setup-code.txt` as described above.)

The desktop app in host mode skips this step: the app proves local presence
through its private pipe.

## 2. Secure your access

The setup screens continue with **Secure your access**:

- **Recovery codes.** You receive 10 codes, shown **once**, and setup does not
  continue until they exist. Store them offline (a password manager or
  paper). Each works once and signs in one device. They are stored on the
  server only as hashes. Regenerating them (Settings, requires a recent
  sign-in) invalidates the previous set.
- **Passkeys**, when available. Passkeys work only when you reach the server
  through a registered **HTTPS** origin with a relying-party ID (they are not
  offered on `http://127.0.0.1` or `http://localhost`). They work in ordinary
  browsers on such an origin. Inside the desktop app's webview they are
  untested and not expected to work for self-hosted domains; use pairing
  codes there.

Then **Reach it from your other devices** (optional; see
[remote access](remote-access.md)) and **Add your mail**.

![The "Reach it from your other devices" step with the Tailscale Serve instructions, dark theme](../assets/screenshots/setup-remote-access-dark.png)

## 3. Add other devices

Ways for another device to sign in:

| Method            | How                                                                                                   | Limits                                                                                                  |
| ----------------- | ----------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| **Pairing code**  | On a signed-in device: Settings > Devices & security > Add a device; enter the code on the new device | 12 characters (60 bits), 10 minutes, single use, one active at a time; needs a recent sign-in to create |
| **Passkey**       | Register a passkey on the new device after signing in once, then use it from then on                  | Registered HTTPS origin with a relying-party ID only; registering needs a recent sign-in                |
| **Recovery code** | Enter one unused recovery code                                                                        | Single use; consumes one of your codes                                                                  |

![Settings > Devices & security: add a device, signed-in devices, passkeys and recovery codes, light theme](../assets/screenshots/settings-devices-light.png)

Wrong pairing-code guesses do not burn the code either; the rate limits allow
at most about 60 guesses in its 10 minutes against 2^60 values.

Every sign-in creates a new session: valid up to 30 days, ends after 7 days
without use, and can be revoked from the devices list in Settings. A session
is two credentials kept by the browser: an `HttpOnly` cookie and a session
token that only the sign-in response carries (the web UI keeps it in the
browser's `localStorage` for that origin and removes it on sign-out). Neither
works without the other.

### The recent sign-in rule

These actions need a **recent sign-in**, on top of the session itself:
changing registered origins (Settings > Hosting), regenerating recovery codes,
registering or deleting a passkey, **creating a pairing code**, and removing an
account. "Recent" means you signed in on this browser less than 60 minutes
ago. The desktop app's own session always counts as recent (it proves local
presence at every launch).

A device signed in with a pairing code **inherits the sign-in time of the
device that created the code**, so pairing cannot turn an old session into a
fresh one. A pairing code printed by `offtray-server setup-code` on the
console counts as a fresh sign-in. Your first session after claiming is fresh,
so first-run setup (recovery codes, a passkey, pairing a second device) works
within the hour.

When an action is refused for this reason, the UI offers **Sign out and sign
in again**. Do that with a passkey, a recovery code, or a pairing code from
the console.

## 4. Add your mail

See [providers](../providers/README.md).

## Locked out

If you have no signed-in device, no usable passkey and no recovery code, but
you can run commands on the server machine:

```sh
offtray-server setup-code            # add --data-dir DIR or --config FILE if not the default
```

After the server has been claimed this gives a **pairing code** (valid 10
minutes) that signs in one device, as a fresh sign-in. It works while the
server is running. On a terminal it is printed; otherwise it is written to
`setup-code.txt` in the data directory and the path is printed. Then, from
that device, create new recovery codes and revoke sessions you no longer
recognise.

![The sign-in screen offering a pairing code or a recovery code, dark theme](../assets/screenshots/sign-in-dark.png)

If you have lost the console as well (for example the server machine is gone),
nobody can sign in, by design. Your mail is still at your providers; set up a
new server, or restore a backup on a new machine if you have the keys (see
[backups and restore](server.md) and
[incident response](../security/incident-response.md)).

Things that look like lock-outs but are not:

- `429` and a countdown after several wrong codes: a rate limit, not a burned
  code. Wait, then try again; the code still works until it expires.
- A code that stopped working: it expired (setup 24 hours, pairing
  10 minutes), was used, or was replaced by a newer one. Create a new one.
- "Sign out and sign in again" on a sensitive action: the recent sign-in rule
  above.
- A browser that has the cookie but lost its stored session token (for
  example after clearing site data) shows sign-in; sign in again.
- Passkeys disappear after the relying-party ID changes: changing it deletes
  passkeys registered under the old ID. Sign in with a pairing or recovery
  code and register new ones.
- On a headless server you cannot delete your last passkey when no unused
  recovery code is left; generate recovery codes first.
