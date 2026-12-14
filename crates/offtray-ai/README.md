# offtray-ai

Optional local AI for Offtray: thread summaries, action items, label
suggestions and reply drafts from a model the owner runs on the same machine
through an Ollama-compatible HTTP API. **Off by default.** While it is off no
mail is read for it and no connection is made.

The feature guide is [`docs/features/local-ai.md`](../../docs/features/local-ai.md);
the design decision is
[ADR 0019](../../docs/architecture/adr/0019-local-ai-loopback-only.md).

## Security model

- **No capabilities.** The crate depends on `offtray-contracts` and
  `offtray-mail` (text extraction) only. It cannot send, move, delete, mark,
  snooze, fetch a URL, read a file or call a tool: its input is plain text and
  label names, its only side effect is one HTTP request to the configured
  endpoint, and its output is a validated `AiTaskResult`. Applying a
  suggestion is an ordinary request the owner makes with an explicit click.
- **Loopback only.** `LoopbackEndpoint::parse` accepts `http://` plus a port
  on `127.x.y.z` (strict dotted decimal), `[::1]` (any spelling of it) or
  `localhost`, which is **never resolved**: it maps to `127.0.0.1` and `::1`
  directly. Integer, octal, hex and short IPv4 forms, IPv4-mapped and
  IPv4-compatible IPv6, zone ids, trailing dots, other names, credentials,
  paths, queries and fragments are rejected. The endpoint is checked when the
  settings are saved, again before every request, and the connected peer
  address is checked to be loopback. Plain HTTP is used because the traffic
  never leaves the machine; TLS to a loopback model server would add a
  certificate for no gain, and there is no fallback to any other host.
- **No redirects** are followed (a `3xx` is an error), **no remote fallback**,
  no model download and no other provider. Nothing in an existing Ollama
  install is changed.
- **Bounded.** Connect 2 s, model list 10 s, inference 120 s; responses capped
  (model list 1 MiB, chat 256 KiB, model content 32 KiB); at most one
  inference at a time with a queue of two (`DEFAULT_QUEUE`), further tasks are
  refused (`AiError::Busy`); every request honours cancellation and closes its
  connection when dropped. `keep_alive` is `60s` so the model unloads soon.
- **Prompts.** Fixed system instructions carry no mail. Mail goes in the user
  message only, as plain text (HTML converted by `offtray-mail`, quoted text
  stripped), between markers with a per-request random nonce
  (`<<<MAIL nonce>>>` … `<<<END MAIL nonce>>>`); runs of `<<<`/`>>>` in the
  mail are shortened so it cannot fake a marker; control, bidi, zero-width,
  tag and variation-selector characters are removed; each message and the
  whole conversation are truncated (4,000 / 12,000 characters, newest eight
  messages).
- **Output.** The request carries a JSON Schema in `format`; the reply is
  parsed strictly (`deny_unknown_fields`, exact shape, length limits per
  field). Tool calls, extra fields, non-JSON, empty or oversized output are
  rejected with a fixed error. Labels must name one of the account's own user
  labels or folders (exact, then case-insensitive match); others, those
  already applied and duplicates are dropped and counted. `suggest_folder`
  answers one of the owner's app-only folders or `null`; any other name, or
  the folder the conversation is already in, becomes `null` with
  `dropped: 1`. Nothing is applied: the owner files it. Free text is
  returned as data for the UI to show as plain text.
- **Privacy.** Nothing derived is stored. Logs carry only the task name, an
  outcome code and the duration: never prompts, output, mail or model names.

## Public API

```rust
use offtray_ai::{AiService, OllamaClient, DEFAULT_QUEUE, TaskInput};

let service = AiService::new(Arc::new(OllamaClient::default()), nonce_source, DEFAULT_QUEUE);
let checked = AiService::check_settings(&settings)?;          // before saving; no request
let models = service.list_models(&settings, &cancel).await?;  // GET /api/tags
let result = service.run(&settings, task_id, TaskInput { task, conversation, labels, applied, folders, current_folder }, &cancel).await?;
service.cancel(task_id);                                       // stop a running or queued task
```

- `endpoint`: `LoopbackEndpoint`, `EndpointError`, `is_loopback_peer`.
- `client`: the `Backend` trait, `OllamaClient` (hyper HTTP/1.1, one fresh
  connection per request), `ClientConfig`, `is_valid_model_name`.
- `prompt`: `ConversationInput`, `MailMessage`, `LabelChoice`,
  `FolderChoice`, `Choices`, `PromptLimits`, `body_text` (text part, else
  HTML converted to text, quoted history skipped), `sanitized_body_text`
  (the same for the reader sanitizer's output, as the engine serves bodies:
  quoted history is skipped by the sanitizer's own quote markers too, since
  the class and id attributes that identify it are gone; never for other
  HTML).
- `output`: strict validation of a reply into `AiTaskResult`.
- `service`: `AiService`, `TaskInput`, `NonceSource`, `DEFAULT_QUEUE`.
- `mock`: `MockBackend` (scripted replies, records requests) for tests.
- `fake` (feature `test-server`, tests only): `FakeOllama`, a scripted
  Ollama-shaped HTTP server bound to `127.0.0.1:0` that records requests and
  counts connections.

Errors are `AiError`, each with a stable `code()` and a display text that
never contains mail, prompts or model output.

## Tests

```sh
cargo test -p offtray-ai
```

- Unit tests: endpoint parsing (IPv4/IPv6 tricks, `localhost`), text
  cleaning, prompt structure and limits, output validation.
- `tests/injection.rs`: every message of `fixtures/prompt-injection.json` and
  `tests/data/injection-extra.json` (send mail, forward secrets, visit links,
  change settings, emit HTML/script, break the JSON, fake delimiters, hidden
  text) through every task, with adversarial mock outputs.
- `tests/ollama_http.rs`: the real client against `FakeOllama`: wire shape,
  redirects not followed, size caps, timeouts, cancellation, unreachable
  servers, `localhost` without a resolver.

The server's `tests/ai.rs` covers the HTTP routes end to end. Checking against
a real Ollama is an owner step (see the feature guide); it is not run here.

Third-party dependencies: `hyper`, `hyper-util`, `http-body-util`, `bytes`,
`tokio`, `serde`, `serde_json`, `thiserror`, `tracing`, `async-trait`; all
MIT or Apache-2.0.
