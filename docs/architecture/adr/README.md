# Architecture decision records

Each record states one decision, why it was made and what it costs. They were
reconstructed on 2026-11-30 from [`ARCHITECTURE.md`](../ARCHITECTURE.md), the
crate READMEs and the code; where a record and the architecture document
disagree, the architecture document wins and the record is a bug.

Format: **Status**, **Context**, **Decision**, **Consequences**,
**Alternatives considered**. Statuses used:

- `accepted`: decided and implemented as described.
- `accepted, implementation in progress`: decided; part of what it describes
  is not built or not integrated yet (the record says which part).
- `superseded by NNNN`: kept for history.

A change that contradicts an accepted record needs a new record that
supersedes it, and for anything touching the security invariants a security
review as well.

| #                                                    | Title                                                                                   | Status                               |
| ---------------------------------------------------- | --------------------------------------------------------------------------------------- | ------------------------------------ |
| [0001](0001-rust-single-executable-server.md)        | Rust stack and one standalone server executable                                         | accepted                             |
| [0002](0002-license-and-dependency-policy.md)        | Apache-2.0 and the dependency license policy                                            | accepted                             |
| [0003](0003-encrypted-storage-sqlcipher.md)          | Encrypted storage with SQLCipher                                                        | accepted                             |
| [0004](0004-blob-store-format.md)                    | Blob store: AES-256-GCM STREAM under a separate key                                     | accepted                             |
| [0005](0005-process-and-trust-model.md)              | Process and trust model: host, headless and client modes                                | accepted                             |
| [0006](0006-owner-setup-and-sign-in.md)              | Owner setup, pairing codes, passkeys, recovery codes, re-authentication                 | accepted                             |
| [0007](0007-request-origin-model.md)                 | Request origin model: Host, Origin, session token, no CORS                              | accepted                             |
| [0008](0008-hostile-mail-rendering.md)               | Hostile mail rendering                                                                  | accepted                             |
| [0009](0009-cryptography-and-post-quantum-policy.md) | Cryptography and post-quantum policy                                                    | accepted, implementation in progress |
| [0010](0010-tls-trust-roots.md)                      | TLS trust roots from the operating system                                               | accepted                             |
| [0011](0011-provider-adapter-contract.md)            | Provider adapter contract, pull-based sync, capability honesty, placement-based views   | accepted                             |
| [0012](0012-sync-engine-outbox-and-send.md)          | Sync engine, durable outbox and the send state machine                                  | accepted                             |
| [0013](0013-desktop-app-on-tauri.md)                 | Desktop app on Tauri                                                                    | accepted                             |
| [0014](0014-footprint-as-a-requirement.md)           | Footprint as a requirement                                                              | accepted                             |
| [0015](0015-no-telemetry-network-destinations.md)    | No telemetry; a closed list of network destinations                                     | accepted                             |
| [0016](0016-contract-source-of-truth.md)             | The HTTP contract has one source of truth; the Rust mirror is proven by tests           | accepted                             |
| [0017](0017-synthetic-fixtures.md)                   | Synthetic fixtures only                                                                 | accepted                             |
| [0018](0018-no-pop3.md)                              | POP3 is not supported                                                                   | accepted                             |
| [0019](0019-local-ai-loopback-only.md)               | Optional local AI: loopback only, no capabilities                                       | accepted                             |
| [0020](0020-backups-to-an-offline-recipient-key.md)  | Backups to an offline recipient key (X-Wing), authenticated manifests, verified restore | accepted                             |
| [0021](0021-signed-release-manifests.md)             | Release manifests signed with Ed25519 and ML-DSA-65                                     | accepted, implementation in progress |
| [0022](0022-web-push.md)                             | Web Push notifications with standard encryption and minimal content                     | accepted                             |
| [0023](0023-provider-draft-sync.md)                  | Provider draft synchronization                                                          | accepted                             |
| [0024](0024-microsoft-graph-adapter.md)              | Microsoft accounts through Microsoft Graph with a bring-your-own public client          | accepted                             |
| [0025](0025-app-only-folders-and-routing.md)         | App-only folders and routing rules                                                      | accepted                             |
