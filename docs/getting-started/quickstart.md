# Quickstart

Offtray is pre-release: there are no downloads, so everything starts from
source. This page gets you from a fresh clone to a running server with
synthetic demo mail in a few minutes. Nothing here needs a mail account or
any secret.

## Prerequisites

- macOS on Apple Silicon. (Linux is expected to work for the server but has
  not been built or tested: see [`../self-hosting/linux.md`](../self-hosting/linux.md).)
- The Rust toolchain through [rustup](https://rustup.rs). The exact version is
  pinned in `rust-toolchain.toml` and installed automatically on first build.
- Node.js 24 (`.node-version`) with Corepack, which ships with Node. pnpm is
  pinned in `package.json`.
- Git, and the Xcode command line tools (`xcode-select --install`).

## Build

```sh
git clone https://github.com/bradwasf/offtray.git
cd offtray
corepack enable                                  # once; makes the pinned pnpm available
pnpm install
corepack pnpm --filter @offtray/web build        # builds apps/web/dist
cargo build --release -p offtray-server          # embeds apps/web/dist in the binary
```

The server binary is `target/release/offtray-server`. If you skip the web
build, the server still builds but serves a placeholder page saying the UI was
not bundled.

Check it:

```sh
./target/release/offtray-server version
# offtray-server 0.1.0 (API v1, web UI embedded)
```

## Run the demo

```sh
./target/release/offtray-server init --data-dir /tmp/offtray-demo --key-files --demo
./target/release/offtray-server run --data-dir /tmp/offtray-demo
```

- `init` creates the data directory (0700), a commented `offtray.toml`, and
  four key files (0600) in `/tmp/offtray-demo.keys`, outside the data
  directory. `--key-files` keeps the throwaway demo out of your Keychain.
- `run` listens on `127.0.0.1:8484`, creates two synthetic accounts, and
  prints:

  ```text
  Owner setup code: XXXX-XXXX-XXXX-XXXX-XXXX
  ```

Open <http://127.0.0.1:8484> **in a browser on the same machine** and enter the
code. You are now the owner. The setup screens then offer recovery codes,
remote access and adding mail; for the demo you can skip to the inbox.

Stop the server with Ctrl-C (it finishes open requests and closes the
database cleanly). Remove the demo:

```sh
rm -rf /tmp/offtray-demo /tmp/offtray-demo.keys
```

## Next

- What the demo contains and what it exercises:
  [`demo-mode.md`](demo-mode.md)
- Run it for real, with keys in the Keychain and access from your other
  devices: [`../self-hosting/README.md`](../self-hosting/README.md)
- The desktop app: [`desktop-app.md`](desktop-app.md)
- Something went wrong: [`../troubleshooting/README.md`](../troubleshooting/README.md)
