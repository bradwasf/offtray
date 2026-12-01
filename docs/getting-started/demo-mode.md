# Demo mode

Demo mode runs the real server, schema, sync engine and API against the
built-in **mock provider** with synthetic mail. No network, no provider, no
credentials. It is the fastest way to see Offtray and the basis of most tests.

## Start it

The quickest way, from a checkout after `make setup`:

```sh
make demo          # throwaway installation under target/demo; Ctrl-C stops it
make clean-demo    # deletes it
```

With the binary directly, either at `init`:

```sh
offtray-server init --data-dir /tmp/offtray-demo --key-files --demo
offtray-server run --data-dir /tmp/offtray-demo
```

or on any existing installation, once:

```sh
offtray-server run --demo
```

`--demo` (or `server.demo = true` in `offtray.toml`) creates the two demo
accounts **only when the database has no accounts**. In the desktop app the
demo flag is a setting that takes effect on the next restart.

## What you get

Two accounts of one fictional owner, generated from a fixed seed by
`packages/testing` and embedded in the server binary:

| Persona    | Mailbox model       | Messages | Conversations |
| ---------- | ------------------- | -------: | ------------: |
| `personal` | labels (Gmail-like) |       96 |            69 |
| `work`     | folders (IMAP-like) |      106 |            70 |

The mix includes long threads, newsletters with remote images and a tracking
pixel (blocked by default), calendar and travel mail, receipts, inline images,
attachments (PDF, PNG, CSV, ZIP), right-to-left and CJK text, sent mail with
Bcc, drafts, archive, junk and trash. Every address and host uses a reserved
domain such as `example.com` or `.example`.

Dates are moved to the present by whole weeks when an account is created, so
weekday names stay right. Some dates written inside message bodies (quoted
reply headers, travel and calendar text) are not rebased and can look stale.

![The demo newsletter with its four remote images blocked and the "Load images" button, dark theme](../assets/screenshots/newsletter-images-blocked-dark.png)

![The composer with a new message from the personal demo account, dark theme](../assets/screenshots/composer-dark.png)

![The command palette listing actions and their keyboard shortcuts, light theme](../assets/screenshots/command-palette-light.png)

## What works in demo mode

Everything the UI does goes through the real engine and storage: reading,
search, Done and undo, labels and folders, snooze, pin, drafts, sending
(recorded by the mock provider, never delivered anywhere), the outbox and the
event stream. The mock provider models both mailbox models and their
differences (for example, Done drops the INBOX label in the labels model and
moves to Archive in the folders model).

## What it does not show

- Real provider behaviour, TLS to providers, authentication failures and
  rate limits (these are covered by fixture tests, not by the demo).
- Push from a real server: the mock provider's "live demo" arrivals are off
  by default.

## Remove it

Delete the data directory and the key directory (or, for a Keychain install,
see [uninstall](../self-hosting/server.md#uninstall)). Nothing else is written
anywhere.
