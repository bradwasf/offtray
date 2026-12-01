# 0017. Synthetic fixtures only

**Status:** accepted

## Context

A mail client is tested with mail. Real mail in a public repository leaks
people's private data permanently, even after deletion.

## Decision

- All fixtures, screenshots, benchmarks and demo content are synthetic,
  generated in-repo by `packages/testing` from a fixed seed and reference time
  (byte-for-byte reproducible), and exported as JSON packs to `fixtures/` with
  `SHA256SUMS`.
- Every address and host uses a reserved domain (`example.com`, `example.org`,
  `example.net`, `.example`, `.test`, `.invalid`, `.localhost`). The only
  exception is the XML namespace name `www.w3.org`, never fetched. Tests scan
  every pack and fail on anything else.
- Protocol peers in tests are in-process fakes (`packages/testing-protocols`
  for IMAP/SMTP, `offtray-testkit-gmail` for Gmail); certificates are
  generated at run time and never committed.
- Real mail, real credentials, logs with content and hostnames of private
  infrastructure never enter the repository, CI or test fixtures.

## Consequences

- Demo mode runs the real schema, sync engine and API against the mock
  provider and the demo packs, with no secrets.
- Behaviour of real providers that the fakes model from documentation rather
  than observation is listed as an assumption in each adapter's README, and
  live testing is a separate, owner-gated step.

## Alternatives considered

- **Anonymised real mail.** Rejected: anonymisation of free text is not
  reliable.
