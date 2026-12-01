# @offtray/e2e

The end-to-end suite against the **real** `offtray-server` binary with its
embedded web UI, in Chromium and WebKit. The fast UI tests against the
in-memory fake API stay in `apps/web/e2e`.

```sh
corepack pnpm --filter @offtray/e2e test            # both engines
corepack pnpm --filter @offtray/e2e test:chromium
corepack pnpm --filter @offtray/e2e test:webkit
```

`support/global-setup.ts` builds the production web UI (`apps/web/dist`,
embedded by the server's build script) and `offtray-server` (debug, into
`$CARGO_TARGET_DIR` or `target/e2e`) once per run. `OFFTRAY_E2E_PROFILE=release`
builds a release binary; `OFFTRAY_E2E_SKIP_BUILD=1` reuses the last build;
`OFFTRAY_E2E_SERVER=/path/to/offtray-server` runs an existing binary;
`OFFTRAY_E2E_LOG=debug` passes `--log debug`; `OFFTRAY_E2E_WORKERS` sets the
parallelism (default 4).

Every test gets its own server (`support/server.ts`): a temporary data
directory, `init --key-files --demo` (never the Keychain), `run` on a free
loopback port, the owner setup code read from `<data>/setup-code.txt` (the
console is a pipe, so the server never prints it), SIGTERM and removal at the
end; a failing test keeps the server log next to its trace. Nothing leaves
the machine (`support/network.ts`): requests to any other origin are
recorded and aborted, or answered with a local pixel for the image hosts a
test allows (the demo newsletter after "Load images"); dialogs and popups
are recorded.

Every JSON response the tests read through `support/api.ts` is validated
against the route's Zod schema from `@offtray/contracts`, so drift between the
real engine's output and the contract fails the test that saw it
(`specs/contract.spec.ts` covers the routes exercised in demo mode).

| Spec               | Covers                                                                                                                                                                                                                                     |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `first-run`        | unreachable screen, claim with the console code, passkeys unavailable on loopback (IP and `localhost`), recovery codes required and shown once, the add-mail step with the demo accounts, inbox; no second claim                           |
| `inbox`            | both accounts and counts, every unified view through infinite scroll, filters, label and folder mailboxes, one-account views                                                                                                               |
| `reader`           | newsletter remote images blocked until "Load images" (network asserted), plain and HTML mail, frame sandbox and CSP, a long thread, quoted history, attachment download headers, raw headers                                               |
| `triage`           | Done/undo, read/unread, star, pin, snooze (preset, custom, wake on time), move, trash/restore, spam/not spam, bulk, Mark all done with one undo, idempotent operation ids, capability refusal; each re-read through the API after a reload |
| `compose`          | new message with autosave, Undo Send, send; reply, reply all, forward; suggestions; attachments; a revision conflict between two devices; scheduled send and cancel; "delivery uncertain" with both owner decisions                        |
| `settings-devices` | preferences persist; pairing a second device, revoking it (`session_ended`); cancelled codes; recovery codes regenerate; hosting origins; sign out and in with a console pairing code; recovery-code sign-in; rate-limit countdown         |
| `live-search`      | a change on one device reaching another through the event stream; structured search; restart durability (SIGTERM, same data directory)                                                                                                     |
| `hostile-a11y`     | every hostile-HTML fixture through the real pipeline (`run --demo-fixture`): no script, no sentinel request, no navigation, no dialog; axe on setup, sign-in, inbox, reader, composer, settings                                            |
| `contract`         | real-engine responses of every exercised route against the contract                                                                                                                                                                        |
