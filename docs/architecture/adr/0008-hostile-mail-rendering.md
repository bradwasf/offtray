# 0008. Hostile mail rendering

**Status:** accepted

## Context

Every header, body, link, image and attachment is attacker-controlled,
including mail that appears to come from known contacts. Mail HTML is the
largest attack surface of any mail client.

## Decision

Independent layers, each tested on its own:

1. **Server-side sanitizer** (`offtray-mail`, `sanitize`): html5ever parses the
   input the way the reader frame will (as `<body>` content, scripting
   disabled, with a nesting cap); dangerous elements are dropped with their
   contents; an allowlist is applied **twice by independent implementations**
   (this crate's own tree walk, then `ammonia` 4.2 with the same allowlist and
   this crate's validators in its attribute filter); the result is re-parsed
   until it is a fixed point; an independent walk verifies the final tree and
   replaces the output with escaped text on any violation. Links keep only
   `http`, `https` and `mailto`; remote image sources are removed and counted;
   `cid:` images become validated `data:` URIs; inline CSS is checked on a
   parsed AST. **Work is bounded** (added after review finding F-04, where
   one crafted message cost about 25 s of CPU per parse): before any HTML
   parse each tag keeps at most 256 attributes and 3 MiB of attribute bytes;
   the number of elements created per parse is capped; the sanitizer has a
   5 s time budget, checked before every parse and between stages, after which
   the body is shown as truncated plain text; MIME parsing checks its 15 s
   budget also before deriving text from HTML.
2. **Sandboxed reader frame** (`apps/web`): every body is rendered only in
   `<iframe sandbox="allow-same-origin" srcdoc=...>` with no `allow-scripts`,
   forms, popups, modals or top navigation. `allow-same-origin` lets the
   parent measure the frame's height and handle links; because scripts never
   run in the frame, same origin gives the content no code to run.
3. **Content Security Policy**: the frame document starts with
   `default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src 'none'; form-action 'none'; base-uri 'none'`.
   `https:` is added to `img-src` only after the owner chooses "Load images"
   for that message. The app page's own CSP (sent by the server) also applies
   to `srcdoc` frames.
4. **Links**: a click never navigates. Because WebKit does not run listeners
   the parent attaches inside a script-less sandboxed frame (Chromium does),
   an inert pre-pass rewrites each link to a same-document fragment with a
   sentinel; the parent notices the `:target` change with a
   `ResizeObserver` and shows the real destination in a dialog before
   anything opens. This finding is why click handlers are not used.
5. **Attachments** are served with `Content-Disposition: attachment`,
   `nosniff`, `Content-Security-Policy: sandbox; default-src 'none'`; only
   inert types (common images, PDF, text) can be previewed, never HTML or SVG.

Mail HTML is never inserted into the application document.

## Consequences

- Hidden content used by newsletters (preheaders) is kept; deceptive CSS
  hiding is not detected.
- `ammonia` brings two MPL-2.0 crates under a scoped exception
  ([0002](0002-license-and-dependency-policy.md)).
- Sanitizing costs up to about 350 ms on the worst 4-5 MB hostile inputs on
  the measuring machine; ordinary mail takes milliseconds. The review's
  400,000-attribute reproduction now takes milliseconds instead of about 25 s
  (`crates/offtray-mail/README.md`). Budgets are checked between steps, not
  inside a library call, so a single step can still overrun them; the
  verification of the F-04 fix is in the review report.
- A same-origin sub-frame could reach the desktop bridge object; mail frames
  run no scripts, so mail cannot.

## Alternatives considered

- **Sanitizer only, rendered into the app document.** Rejected: one bug would
  be script execution in the authenticated origin.
- **Sandbox without `allow-same-origin`.** Considered; the parent then cannot
  observe link activation or measure height without scripts in the frame.
- **`lightningcss` for CSS** (MPL-2.0, large) and ammonia's own style filter
  (keeps `url()`): rejected in favour of `raffia` and an own filter.
