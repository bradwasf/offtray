# @offtray/website

The public product website: plain prerendered HTML and one stylesheet,
served by Cloudflare Workers Static Assets. It is completely separate from
anyone's mail server: no mailbox functionality, no sign-in, no API, no
analytics, no cookies, no forms, no remote fonts and no requests to other
origins. Content reads the same with JavaScript off.

How to build, test and deploy it: [`docs/development/website.md`](../../docs/development/website.md).

## How it works

`pnpm --filter @offtray/website build` (or `make website`) runs
`scripts/build.ts`, which calls `buildSite()` in `src/build.ts`:

1. **Read the repository** (`src/data/`). Nothing is hard-coded twice:
   - identity (name, version, repository URL, website URL) from
     `project.config.json`;
   - the provider matrix, status definitions and capability table from
     `docs/providers/README.md`;
   - release history, and whether any release exists, from `CHANGELOG.md`
     (only a dated version heading counts as a release);
   - the documentation index from `docs/README.md`;
   - the cryptography and post-quantum table from
     `docs/architecture/ARCHITECTURE.md`;
   - the licence from the root `package.json`.

   A small Markdown reader (`src/data/markdown.ts`) turns these into a tree;
   text is escaped by React, never passed through as HTML. Every relative
   link becomes a GitHub URL and **must exist in the checkout**, or the build
   fails. A document that changes shape (a missing heading, an unknown
   status, an undated release) also fails the build instead of producing a
   wrong page.

2. **Render** each page with React's `renderToStaticMarkup`
   (`src/render/`). React and `lucide-react` run only at build time; icons
   become inline SVG. Guides that other work is still writing
   (`docs/self-hosting/container.md`, `docs/getting-started/pwa.md`) are
   linked only when they exist; otherwise the page says the feature is
   planned.

3. **Stage** the pages, `src/site.css` and the screenshots in
   `build/stage/`. Screenshots come from `docs/assets/screenshots/`
   (synthetic demo data); `src/images/png.ts` makes 720 and 1080 px wide
   variants with a small dependency-free PNG reader, area-average resizer and
   writer on `node:zlib`. Variants are cached in
   `node_modules/.cache/offtray-website/`.

4. **Bundle** with Vite (multi-page, `base` set to the serving path):
   fingerprinted CSS and images under `assets/`, the shared design tokens
   from `@offtray/ui/tokens.css` inlined, no JavaScript files, no `data:`
   URIs. `public/` (the envelope illustration, link preview and site icons) is
   copied as is.

5. **Check the output** (`src/check/output.ts`): every page has exactly one
   CSP meta element with `default-src 'self'`, `script-src` allowing only
   the hash of the site script, `object-src`, `base-uri` and `form-action`
   `'none'`, and no host sources; no inline script without its hash, no
   event-handler or `style` attributes, no `<style>`, forms, frames or
   objects; nothing loaded from another origin (HTML or CSS); every internal
   link, asset and fragment resolves; every link into the GitHub repository
   names a file or directory (and Markdown heading) that exists, or
   versioned release tags; outbound links are `https:`. Any problem fails the
   build.

## The one script

`src/render/csp.ts` holds the only script: inline in `<head>` so a chosen
theme applies before first paint, allowed by its SHA-256 hash. Without it the
page follows `prefers-color-scheme` and the theme switch stays hidden. The
switch stores `dark` or `light` in this browser's `localStorage` (never a
cookie) and forgets it when you pick the theme the system already uses.
The install page also offers a copy button when the clipboard API is available.
The product tour, mobile menu and FAQ use native controls and work without JavaScript.

## Design

Dark first, using the app's own tokens (`--bg`, `--text`, `--accent`, the
spacing, radius, font and motion scales) so the site and the app look like
one product; system fonts only. Mobile first, readable from 320 px wide, no
horizontal page scroll (wide tables scroll inside a labelled, focusable
region). Screenshots exist in both themes; CSS shows the one matching the
page's theme and lazy loading means the other is never downloaded.
Reduced motion turns transitions off.

## Tests

```sh
pnpm --filter @offtray/website test       # Vitest: parsers, PNG, full build + output check
pnpm --filter @offtray/website test:e2e   # Playwright: Chromium + WebKit, 320 px and 1280 px, dark + light, axe
pnpm --filter @offtray/website typecheck
```

- `test/png.test.ts`: round trips, linear-light averaging, refusing
  unsupported files.
- `test/markdown.test.ts`, `test/providers.test.ts`,
  `test/changelog.test.ts`, `test/repo.test.ts`: extraction from synthetic
  documents and from the real ones, including a cross-check that every
  preset in `crates/offtray-provider-imap/src/presets.rs` has the same status
  in `docs/providers/README.md`.
- `test/output.test.ts`: builds the whole site under a project-site base path
  and checks it, then plants fifteen kinds of defect in a copy and proves the
  checker reports each.
- `e2e/site.spec.ts`: every page at phone and desktop width in both themes:
  renders, fits without horizontal scroll, has no broken images, passes axe
  (WCAG 2.2 AA tags), makes no request to another origin and logs no console
  error (a CSP violation would); the theme switch; JavaScript off; skip link
  and navigation; the release statement on the download page.

## Public API

Internal package; `src/build.ts` exports `buildSite(options)` and
`projectLicense()`, `src/check/output.ts` exports `checkOutput(options)`.
Nothing is published.
