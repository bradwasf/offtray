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

The reviewer then verified the fixes in two further passes, recorded in the
report:

- At `bdfbe5e`: seven of the nine fixed, F-03 and F-04 partly fixed, and two
  new findings: F-10 (Medium, quadratic HTML serialization, multiplied by
  repeated opens) and F-11 (Low, one anonymous client could block sign-in).
- At `07b6ce9`: F-03, F-04 and F-10 fixed, with no finding at Medium or above
  open. F-11 was fixed for a single address and re-filed as F-12 (Low) for an
  attacker with many addresses.

Two later reviews covered the build-out and the Microsoft Graph adapter.
Their fixes were re-verified on 2026-12-11 and again on 2026-12-14, when the
remaining informational findings were also fixed (I-1, I-2, I-4, I-7, I-12,
G-03) and every fix from that day was reviewed once more before merging. That
last pass found two Medium issues in the new fixes themselves (one LAN address
could keep the owner's other devices from connecting; the release `sign` job
ran the build's app next to the signing secrets), both fixed. What remains
open is listed under
[Still open](review-2026-12.md#still-open-1) in the report.

This was a review by an independent reviewer, not a formal audit or
certification.

Everything else in this section is the project's own analysis.

| Document                                             | Contents                                                                                    |
| ---------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| [`threat-model.md`](threat-model.md)                 | Assets, actors, trust boundaries, threats with severity, mitigations in code, residual risk |
| [`data-at-rest.md`](data-at-rest.md)                 | What is encrypted, with which keys, where keys live, and what that does and does not stop   |
| [`network-destinations.md`](network-destinations.md) | Every outbound connection the software makes, and why                                       |
| [`incident-response.md`](incident-response.md)       | What to do when a password, token, device or the server host is compromised or lost         |
| [`verifying-releases.md`](verifying-releases.md)     | Checking a download against the signed release manifest (Ed25519 and ML-DSA-65)             |
| [`../../SECURITY.md`](../../SECURITY.md)             | How to report a vulnerability, scope, and the one-page security model                       |

Binding rules for code are in
[`../architecture/ARCHITECTURE.md`](../architecture/ARCHITECTURE.md) and
[`../../AGENTS.md`](../../AGENTS.md); the reasoning behind them is in the
[decision records](../architecture/adr/README.md), especially 0005 to 0010.
