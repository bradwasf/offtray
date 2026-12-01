# Security documentation

Offtray handles plaintext mail and provider credentials on a machine the owner
controls. These documents say what it protects against, how, and where the
protection ends.

> [!NOTE]
> No security audit has been completed. An independent review is in progress;
> its report will be published as `docs/security/review-2026-12.md` when it is
> finished. Until then, treat everything here as the project's own analysis.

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
