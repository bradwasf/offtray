# offtray-testkit-protocols

Test-only Rust client for the fake IMAP server and SMTP sink of
`packages/testing-protocols` (see that package's README, "Control CLI").
Used by `offtray-provider-imap`'s tests and, later, any crate that needs a
real IMAP/SMTP peer on loopback.

## How it works

`FakeServers::spawn()` finds the repository root (`OFFTRAY_REPO_ROOT`, else
the nearest ancestor of this crate or of the working directory that contains
`packages/testing-protocols/src/cli.ts`), checks that the workspace is
installed (`node_modules/tsx`), and starts

```sh
node --import tsx packages/testing-protocols/src/cli.ts   # Node from PATH or OFFTRAY_NODE
```

with piped stdio. Requests are newline-delimited JSON; replies are matched by
`id` and read in order under a lock (no pipelining), each with a 30 s
timeout. stderr is drained into a bounded buffer (last 64 lines) that is
quoted when the process dies. The child is killed when the `FakeServers`
value is dropped (`kill_on_drop`), and exits on its own when its stdin
closes, so a crashed test process leaves nothing behind. `shutdown()` closes
stdin and waits up to five seconds.

**Missing prerequisites** (no repository root, no `pnpm install`, no Node)
are a clear error naming the fix. With `OFFTRAY_SKIP_PROTOCOL_TESTS=1`,
`spawn_or_skip` (and the `fakes_or_skip!()` macro) print
`SKIPPED <test>: ...` to stderr and the test returns early.

**One process per test** (decision): process start is about 0.1-0.3 s with
`tsx`'s cache, tests stay fully isolated (ports, PKIs, fault rules, logs),
run in parallel without cross-talk, and Tokio's child-process I/O stays tied
to the test's own runtime. Suites that run cases sequentially on one runtime
(the conformance runner) share one process and start fresh servers per case.

## Public API

- `FakeServers`: `spawn`, `spawn_or_skip`, `shutdown`, `call_raw`, `call`,
  and one typed method per CLI method: `ping`, `version`, `methods`,
  `reset`, `pki_create`, `imap_start`, `imap_stop`, `imap_add_message`,
  `imap_remove_message`, `imap_set_flags`, `imap_create_folder`,
  `imap_rename_folder`, `imap_delete_folder`, `imap_bump_uid_validity`,
  `imap_set_capabilities`, `imap_enable_capability`,
  `imap_disable_capability`, `imap_set_password`, `imap_drop_connections`,
  `imap_set_response_delay`, `imap_inject_fault`, `imap_fail_auth`,
  `imap_remove_fault`, `imap_clear_faults`, `imap_command_log`,
  `imap_flag_setting_fetches`, `imap_global_expunges`, `imap_seen_by_fetch`,
  `imap_auth_log`, `imap_clear_logs`, `imap_stats`, `imap_folders`,
  `imap_messages`, `smtp_start`, `smtp_stop`, `smtp_set_faults`,
  `smtp_clear_faults`, `smtp_drop_connections`, `smtp_messages`,
  `smtp_auth_log`, `smtp_clear_logs`, `smtp_stats`.
- Builders and types: `PkiRequest` (`hostnames`, `variant`), `Pki`
  (`ca_cert_pem`, ...), `TlsSpec` (`implicit` / `starttls` / `plaintext`,
  `versions`, `ecdh_curve`), `ImapStartRequest` (`capabilities`,
  `disable`, `enable`, `users`, `folder`, `delimiter`, `default_folders`),
  `SmtpStartRequest`, `Fault` + `FaultAction`, `SmtpFaults` + `RcptFault` +
  `SmtpReply`, `FlagMode`, `CertVariant`, `TlsMode`, and reply structs
  (`ImapServer`, `SmtpServer`, `CommandLogEntry`, `StoredMessage`,
  `ReceivedMessage`, ...).
- `SyntheticMessage`: tiny RFC 5322 builder (reserved domains; subject,
  date, Message-ID, In-Reply-To, References, body, one attachment).
- Constants `IMAP_HOST`, `SMTP_HOST`, `DEFAULT_USER`, `DEFAULT_PASSWORD`;
  env names `SKIP_ENV`, `REPO_ROOT_ENV`, `NODE_ENV`.

## Tests

`tests/cli.rs` calls every method against the real CLI and checks the typed
replies.
