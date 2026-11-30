# offtray-ipc

The desktop app <-> `offtray-server` stdio protocol: message types, an NDJSON
codec with a hard line cap, and (feature `tokio`) async reader/writer helpers.

The source of truth is
[`packages/contracts/src/desktop-ipc.ts`](../../packages/contracts/src/desktop-ipc.ts).
This crate mirrors it exactly: the same `type` tags, camelCase fields, the
same bounds (string lengths counted in UTF-16 code units, like zod), integers
accepted the way `z.number().int()` accepts them. A test reads the TypeScript
file and fails on drift.

## Wire format

- One JSON object per line, UTF-8, `\n` terminated (`\r\n` tolerated).
- The shell writes to the server's **stdin**, the server writes to its
  **stdout**; **stderr** is logs only. Secrets travel only over this pipe,
  never in argv or the environment.
- Lines over `MAX_LINE_BYTES` (512 KiB) are dropped without being buffered
  and reported once; framing recovers at the next newline.
- A JSON object with a string `type` this version does not know decodes to
  `Decoded::Unknown` (sanitised name, at most 64 characters) so both sides can
  ignore and count it. Everything else that does not validate is a
  `DecodeError` (`Oversized`, `Truncated`, `NotUtf8`, `NotJson`,
  `NotAnObject`, `MissingType`, `Invalid { message_type }`). Errors never
  carry message content (lines can contain secrets).
- Unknown fields are ignored (zod strips them). Duplicate keys: last wins.

## API

```rust
use offtray_ipc::*;

// Decode one line.
match decode_line::<ServerToShell>(line)? {
    Decoded::Message(ServerToShell::Ready(r)) => { /* r.port, r.origin, r.server_version */ }
    Decoded::Message(other) => { /* … */ }
    Decoded::Unknown(t) => { /* count t.as_str() */ }
}

// Encode one message, including the trailing newline.
let bytes = encode_line(&ShellToServer::Shutdown)?;

// Incremental framing over any byte source (sync).
let mut framer = LineFramer::default();
let mut frames = Vec::new();
framer.push(chunk, &mut frames); // Frame::Line / Frame::Oversized / Frame::TruncatedAtEof

// The id of an invalid `secret.*` request, so it can be answered `ok: false`.
let id: Option<RequestId> = request_id_of(line);
```

With `features = ["tokio"]`:

```rust
let mut reader = NdjsonReader::new(child_stdout);
while let Some(msg) = reader.next_message::<ServerToShell>().await? { /* Result<Decoded<_>, DecodeError> */ }

let mut writer = NdjsonWriter::new(child_stdin);
writer.send(&ShellToServer::Shutdown).await?;   // one line, flushed
writer.close().await?;                            // the peer sees EOF
```

Types: `ShellToServer` (`Init`, `SecretResult`, `Shutdown`), `ServerToShell`
(`Ready`, `Fatal`, `SecretGet/Set/Delete`, `Badge`, `Notify`), `WebToShell`
(`OpenExternal`, `UiReady`, `ShowHostSettings`, `RemoteImages`),
`ShellCommand`, `FatalCode`, and validated newtypes (`SecretKey`,
`Base64Key`, `BootstrapSecret`, `SecretValue`, `NotifyTitle`, `NotifyBody`,
`ExternalUrl`, `UrlString`, `NonEmptyString`, `RequestId`,
`RedactedString`). Secret-bearing types print `<redacted>` in `Debug`, have no
`Display` and are zeroized on drop.

## Protocol addition: `init.blobKey`

`Init` has a required `blobKey` (base64, 32 bytes, independent of
`databaseKey`) for the AES-256-GCM blob store. The TypeScript schema does not
have it yet (zod strips it, so TS consumers keep working); the contract owner
needs to add `blobKey: base64Key` to `ShellToServer.init`. `webRoot` is kept
because the contract requires it, although the Rust server embeds its UI; the
desktop app sends `"embedded"`.

## The stub server (`examples/stub-server.rs`)

A dependency-light stand-in for `offtray-server` (std threads, this crate,
`serde_json`), used as the desktop app's sidecar until the real server exists.

```sh
CARGO_TARGET_DIR=target/ipc cargo build -p offtray-ipc --example stub-server
target/ipc/debug/examples/stub-server desktop-host     # stdio protocol, as the app runs it
target/ipc/debug/examples/stub-server run --port 8080 --setup needs_owner   # headless, for client mode
```

`desktop-host`: reads `init`, binds `127.0.0.1` (preferred port, else a free
one), sends `ready`, one unknown message type, runs a `secret.set/get/delete`
round trip plus one request with an invalid key (which must be answered
`ok: false`), sends `badge` (3) and `notify`, and exits on `shutdown` or stdin
EOF. HTTP: `GET /healthz`, `GET /api/v1/meta`,
`POST /api/v1/auth/desktop/exchange` (single-use bootstrap secret, compared
in constant time, `Set-Cookie: offtray_session=…; Path=/; HttpOnly;
SameSite=Strict`), `GET /api/v1/auth/session`, a strict `Host` check (421),
and a test page that exercises the bridge, the navigation and request
policies and sub-frame isolation against a second loopback origin that counts
every hit. `GET /api/v1/stub/selftest` reports what the stub saw (init
summary without secrets, environment variable _names_, argv, a sandbox
probe). Test-only flags: `--fatal=<code>`, `--no-ready`,
`--exit-after-ready=<ms>`, `--protocol-noise`, `--strict-port`,
`--ignore-shutdown`, `--port-file=<path>`.

It never writes keys, the bootstrap secret, cookies or secret values to
stderr.

## Tests

```sh
CARGO_TARGET_DIR=target/ipc cargo test -p offtray-ipc
CARGO_TARGET_DIR=target/ipc cargo test -p offtray-ipc --all-features   # + async reader/writer
```

Golden lines for every message in both directions (exact encodings and round
trips), the contract bounds (UTF-16 lengths, safe integers, base64 key
pattern, secret-key matrix), malformed, oversized, truncated and unknown
input, redaction, and a drift check against `desktop-ipc.ts`.
