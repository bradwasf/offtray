# Security documentation

Offtray handles plaintext mail and provider credentials on a machine the owner
controls. These documents say what it protects against, how, and where the
protection ends.

## Independent security review

An independent reviewer, who wrote none of the code, reviewed commit
`0e3a44c` (source review plus attacks on a running server):
[`review-2026-12.md`](review-2026-12.md).

| Severity | Findings at `0e3a44c` |
| -------- | --------------------- |
| Critical | 0                     |
| High     | 0                     |
| Medium   | 4 (F-01 to F-04)      |
| Low      | 5 (F-05 to F-09)      |

All nine findings have been addressed in the code since:

| Finding | Subject                                                           | Change                                                                                                                 |
| ------- | ----------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| F-01    | Re-authentication bypass through pairing and passkey registration | Both need a recent sign-in; a paired session inherits the minting session's sign-in time                               |
| F-02    | Loopback session cookie shared with other services on 127.0.0.1   | Every session route needs the session token as well as the cookie                                                      |
| F-03    | Unauthenticated connection exhaustion                             | Per-client connection cap, body and idle deadlines, anonymous in-flight cap, oldest anonymous connection evicted first |
| F-04    | Quadratic HTML parsing                                            | Per-tag attribute caps, element caps per parse, a sanitizer time budget                                                |
| F-05    | Rate limits keyed only by socket peer behind a proxy              | `access.trusted_proxies`, used for rate limiting only                                                                  |
| F-06    | Code burning and bootstrap lockout                                | Wrong guesses no longer burn codes or lock the bootstrap secret; rate limits, expiry and entropy bound guessing        |
| F-07    | Setup code in service logs                                        | Without a terminal the code goes to a 0600 file in the data directory, not stderr                                      |
| F-08    | Release build depended on an untracked directory                  | The directory is tracked                                                                                               |
| F-09    | Release binary embedded the builder's home directory              | `scripts/build-release.sh` (behind `make server`) and the desktop build remap and verify build paths                   |

An independent verification of these fixes is being appended to the report
by the reviewer. Read the report itself for its current state; this page does
not summarise the verification.

Everything else in this section is the project's own analysis.

| Document                                             | Contents                                                                                    |
| ---------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| [`threat-model.md`](threat-model.md)                 | Assets, actors, trust boundaries, threats with severity, mitigations in code, residual risk |
| [`data-at-rest.md`](data-at-rest.md)                 | What is encrypted, with which keys, where keys live, and what that does and does not stop   |
| [`network-destinations.md`](network-destinations.md) | Every outbound connection the software makes, and why                                       |
| [`incident-response.md`](incident-response.md)       | What to do when a password, token, device or the server host is compromised or lost         |
| [`../../SECURITY.md`](../../SECURITY.md)             | How to report a vulnerability, scope, and the one-page security model                       |

Binding rules for code are in
[`../architecture/ARCHITECTURE.md`](../architecture/ARCHITECTURE.md) and
[`../../AGENTS.md`](../../AGENTS.md); the reasoning behind them is in the
[decision records](../architecture/adr/README.md), especially 0005 to 0010.
