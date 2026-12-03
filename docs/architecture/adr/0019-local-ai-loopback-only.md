# 0019. Optional local AI: loopback only, no capabilities

**Status:** accepted

## Context

Owners asked for thread summaries, action items, label suggestions and reply
drafts. Language models are easy to manipulate with text inside the mail they
read (prompt injection), and sending mail to a hosted model service would
contradict Offtray's privacy model and its closed list of network
destinations ([ADR 0015](0015-no-telemetry-network-destinations.md)).
`fixtures/prompt-injection.json` already defined the attacks any AI feature
must withstand.

## Decision

1. **Off by default; opt-in per installation.** Settings are one row in the
   encrypted store (`ai_settings`, migration 6). While off, the AI routes
   refuse before reading any mail and no connection is made.
2. **Local only.** The only model backend is an Ollama-compatible HTTP API at
   an owner-configured **loopback** address: `127.0.0.0/8` in strict dotted
   decimal, `::1`, or `localhost` (mapped to `127.0.0.1` and `::1` without a
   DNS lookup). The address is validated when saved and before every
   connection, and the connected peer must be loopback. No redirects, no
   remote fallback, no other provider, no model download, no change to the
   model server's configuration. Plain HTTP is accepted because the traffic
   never leaves the host; TLS would add certificate management without
   protecting anything.
3. **No capabilities.** The `offtray-ai` crate depends only on the contract
   and text-extraction crates. It receives plain text and label names and
   returns a validated suggestion; it cannot reach the engine, storage, the
   network beyond its one endpoint, files or tools. Server handlers only read.
   Suggestions are applied by the owner's click through the ordinary action
   and draft APIs.
4. **Mail is data.** Fixed instructions without mail; mail in a separate
   message between per-request nonce markers; marker look-alikes shortened;
   invisible characters removed; bounded input (eight newest messages,
   4,000 / 12,000 characters).
5. **Strict output.** A JSON Schema in Ollama's `format`; strict parsing
   (no unknown fields, length limits); tool calls refused; labels mapped onto
   the account's own labels, everything else dropped. The UI renders model
   text as plain text only.
6. **Bounded and private.** One inference at a time with a queue of two;
   timeouts, cancellation that closes the connection, response size caps,
   `keep_alive` 60 s. Nothing derived is stored; logs carry only task,
   outcome code and duration.

## Consequences

- The network-destination list gains one entry, the configured loopback
  address, contacted only on an explicit click while the feature is on.
- Any local process able to listen on the configured port could receive the
  text of conversations the owner asks about. This is the same trust level as
  other same-user local processes (threat T7); the address is shown in
  Settings and nothing is sent without a click.
- A successful injection can at worst mislead the owner with a wrong summary
  or suggestion, which is labelled as model output and acted on only by the
  owner.
- Quality depends on the owner's model; small models may fail the schema,
  which surfaces as an error rather than a guess.

## Alternatives considered

- **Hosted AI APIs.** Rejected: mail would leave the owner's machines and the
  network-destination list would no longer be closed.
- **Letting the model call tools** (label, archive, draft). Rejected: turns
  prompt injection into actions on the mailbox.
- **Caching results.** Not done: summaries are derived mail content and would
  need encryption, bounds and purge-with-source; recomputation is cheap
  enough at one click.
- **Allowing LAN addresses for a model server on another machine.** Rejected
  for now: it would send mail over the network in plain HTTP and widen the
  SSRF surface (T15).
