# 0014. Footprint as a requirement

**Status:** accepted

## Context

The server runs all day on the owner's own machine, often a laptop. If it
costs battery, memory or CPU, people turn it off and mail stops syncing.

## Decision

- **Single-threaded async runtime**: Tokio `current_thread` for HTTP and the
  engine, with a blocking pool of at most 8 threads (SQLite, files) that exit
  after 10 idle seconds.
- **Utility QoS on macOS** for the blocking threads (`src/qos.rs`, the server's
  only `unsafe`); the HTTP thread keeps the default class. On Linux this is a
  no-op; use the service manager's `Nice=`.
- **Idle is idle.** IMAP IDLE where available, otherwise a polling interval of
  5 minutes with jitter; no busy loops; timers only for something actually
  due (a snooze, a send, a retry). Parked workers hold no timers. The only
  idle timer is one keep-alive per open event stream every 50 seconds.
- **Bounded everything**: connection caps, bounded queues and channels,
  streaming for large bodies and attachments, no unbounded caches.
- **Measured, not assumed**: numbers are recorded in
  [`docs/implementation-status.md`](../../implementation-status.md).

## Consequences

Measured on an Apple M5 Pro, macOS 27, release build, synthetic demo data
(2026-11-30/12-01), as measurements on that machine and not guarantees:

- Idle server with two demo accounts and one open event stream: 0.0 % CPU,
  0 idle wakeups, about 12 MB memory footprint (about 26-29 MB RSS),
  2 threads.
- Server binary about 20 MB stripped with the UI embedded (19.8 MB at first,
  20,859,216 bytes for the build of 2026-11-30).
- `tests/process.rs` `idle_footprint` (ignored by default) guards against
  regressions: over 60 idle seconds with one event stream, CPU time may grow
  by at most 20 ms and the engine and providers may log nothing; measured
  +0 ms on 2026-11-30.

Costs: one async thread means a long CPU task would delay others, so CPU-heavy
work (MIME parsing, sanitizing) runs on the blocking pool; per-account
concurrency is deliberately low.

## Alternatives considered

- **Multi-threaded runtime by default.** Rejected: more idle threads and
  wakeups for no benefit at one owner's load.
- **Short polling intervals for "instant" mail.** Rejected: push where the
  provider supports it, patience where it does not.
