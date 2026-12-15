# Quickstart

Offtray is pre-release: there are no downloads, so everything starts from
source. This page gets you from a fresh clone to a running server with
synthetic demo mail in a few minutes. Nothing here needs a mail account or
any secret.

For the Mac desktop app, see [Install with Homebrew](desktop-app.md#install-with-homebrew).

## Prerequisites

- macOS on Apple Silicon. (Linux is expected to work for the server but has
  not been built or tested: see [`../self-hosting/linux.md`](../self-hosting/linux.md).)
- The Rust toolchain through [rustup](https://rustup.rs). The exact version is
  pinned in `rust-toolchain.toml` and installed automatically on first build.
- Node.js 24 (`.node-version`) with Corepack, which ships with Node. pnpm is
  pinned in `package.json`; `make setup` installs it without a global
  `corepack enable`.
- Git, and the Xcode command line tools (`xcode-select --install`).

## Run the demo

```sh
git clone https://github.com/bradwasf/offtray.git
cd offtray
make setup        # once: the pinned pnpm and the JavaScript dependencies
make demo
```

`make demo` builds the web UI and a debug server, then:

- recreates a throwaway installation under `target/demo` (data directory
  `target/demo/data`, keys as plain files in `target/demo/data.keys`, never the
  Keychain) with two synthetic accounts;
- runs the server on `127.0.0.1:8484` (`make demo DEMO_PORT=8585` for another
  port). On a terminal it prints:

  ```text
  Owner setup code: XXXX-XXXX-XXXX-XXXX-XXXX
  ```

  When the console is not a terminal, the code is not printed; it is in
  `target/demo/data/setup-code.txt` instead.

Open <http://127.0.0.1:8484> **in a browser on the same machine** and enter the
code. You are now the owner. The setup screens then ask you to save recovery
codes and offer remote access and adding mail; the demo accounts are already
there.

![Claiming the server with the setup code, light theme](../assets/screenshots/setup-claim-light.png)

Stop the server with Ctrl-C (it finishes open requests and closes the
database cleanly). Remove the demo with `make clean-demo`.

![The demo inbox with a conversation open, light theme](../assets/screenshots/inbox-light.png)

## The same with plain commands

If you prefer not to use `make` (the development guide has the details):

```sh
corepack enable && pnpm install
corepack pnpm --filter @offtray/web build        # builds apps/web/dist
cargo build --release -p offtray-server          # embeds apps/web/dist in the binary
./target/release/offtray-server init --data-dir /tmp/offtray-demo --key-files --demo
./target/release/offtray-server run --data-dir /tmp/offtray-demo
```

A plain `cargo build` embeds absolute build paths in the binary; `make server`
(which runs `scripts/build-release.sh`) remaps and verifies them, and is what
you should use for a binary you keep.

## Next

- What the demo contains and what it exercises:
  [`demo-mode.md`](demo-mode.md)
- Run it for real, with keys in the Keychain and access from your other
  devices: [`../self-hosting/README.md`](../self-hosting/README.md)
- The desktop app: [`desktop-app.md`](desktop-app.md)
- Something went wrong: [`../troubleshooting/README.md`](../troubleshooting/README.md)
