# Offtray documentation

Everything here describes what the code does today. Anything not built yet is
labelled planned; anything not verified is labelled unverified or untested.
Current state: [`implementation-status.md`](implementation-status.md) and
[`acceptance-matrix.md`](acceptance-matrix.md). What is left for the owner
to check by hand: [`live-testing.md`](live-testing.md).

| Section                                          | For                                                                                                                                                                               |
| ------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [Getting started](getting-started/quickstart.md) | Trying Offtray: [quickstart](getting-started/quickstart.md), [demo mode](getting-started/demo-mode.md), [desktop app](getting-started/desktop-app.md)                             |
| [Self-hosting](self-hosting/README.md)           | Running your own server: [server](self-hosting/server.md), [first run](self-hosting/first-run.md), [remote access](self-hosting/remote-access.md), [Linux](self-hosting/linux.md) |
| [Providers](providers/README.md)                 | Adding mail accounts, provider status, adding a provider                                                                                                                          |
| [Features](features/local-ai.md)                 | Optional features: [local AI](features/local-ai.md) (off by default)                                                                                                              |
| [Notifications](features/notifications.md)       | “New email” Web Push on phones, tablets and browsers: what the push services see, setup, limits                                                                                   |
| [Security](security/README.md)                   | Threat model, data at rest, network destinations, incident response                                                                                                               |
| [Architecture](architecture/ARCHITECTURE.md)     | The binding architecture and the [decision records](architecture/adr/README.md)                                                                                                   |
| [Development](development/README.md)             | Building, testing, changing the contract                                                                                                                                          |
| [Troubleshooting](troubleshooting/README.md)     | Common problems and what to check                                                                                                                                                 |

Crate-level detail lives in each crate's README under `crates/` and in
`apps/*/README.md`; these documents link to them rather than repeat them.
