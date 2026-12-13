# The public website

`apps/website` builds the project's public website: static pages about
Offtray (what it is, features, security, providers, download and build
instructions, documentation links, release history, FAQ). It is not part of
the mail client and never talks to anyone's server. How it is built and what
it checks: [`apps/website/README.md`](../../apps/website/README.md).

> [!NOTE]
> Built and tested locally. **Not deployed:** the Pages workflow never
> deployed (GitHub Pages is not enabled) and was removed on 2026-12-12 until
> the first release. Restore it with
> `git checkout 6c19321 -- .github/workflows/pages.yml`, then do the one-time
> owner step below.

## Build and preview locally

```sh
make setup                      # once
make website                    # builds and checks apps/website/dist (base path /)
corepack pnpm --filter @offtray/website preview   # http://127.0.0.1:4319/
```

For the path GitHub Pages uses for a project site, build with the repository
name as base path and preview with the same base:

```sh
make website WEBSITE_BASE=/offtray/
corepack pnpm --filter @offtray/website exec vite preview --outDir dist --base /offtray/ --port 4319
```

The build fails, with the reason, if a linked repository file is missing, if
a source document changed shape (for example an unknown provider status or
an undated release in `CHANGELOG.md`), or if the output check finds a
problem: an external request, an unhashed inline script, a broken internal
link or asset, a missing fragment.

There is no development server with live reload; rebuilding takes about a
second once the screenshot variants are cached (the first build resizes them
and takes several seconds).

## Tests

```sh
corepack pnpm --filter @offtray/website test      # unit tests and a full build + output check
make website-e2e                                   # Playwright, Chromium and WebKit
```

The browser suite needs the Playwright browsers
(`corepack pnpm --filter @offtray/website exec playwright install chromium webkit`).
It builds the site under `/site-e2e/` into `apps/website/build/e2e`, serves it
with `vite preview`, and visits every page at 320 px and 1280 px wide in dark
and light themes, running axe (WCAG 2.2 AA tags) on each, failing on any
request to another origin or any console error.

## What the pages are made from

Edit these, not the website, to change what it says:

| Page section                   | Source                                                                               |
| ------------------------------ | ------------------------------------------------------------------------------------ |
| Name, version, repository link | `project.config.json`                                                                |
| Provider matrix and statuses   | `docs/providers/README.md` (cross-checked against the presets in code by a test)     |
| Release history, release state | `CHANGELOG.md`; a release exists once a `## [x.y.z] - YYYY-MM-DD` heading exists     |
| Documentation by topic         | `docs/README.md`                                                                     |
| Cryptography table             | `docs/architecture/ARCHITECTURE.md`, section "Cryptography and post-quantum posture" |
| Screenshots                    | `docs/assets/screenshots/` (synthetic demo data), chosen in `src/render/shots.ts`    |
| Container and phone guides     | `docs/self-hosting/container.md`, `docs/getting-started/pwa.md`, linked when present |
| Everything else                | the page components in `apps/website/src/render/pages/`                              |

The download page never shows a version or a download link the repository
does not support: while `CHANGELOG.md` has no dated release it says there is
no release and points to building from source; once one exists it links to
`<repository>/releases/latest`.

## Deploying to GitHub Pages

Once restored (see the note at the top), `.github/workflows/pages.yml`
builds, tests and deploys the site on a push to
`main` that touches the website or its sources, and on manual dispatch. It
uses no secrets; the build job has `contents: read` and `pages: read`, the
deploy job `pages: write` and `id-token: write`. The base path comes from
`actions/configure-pages`: `/<repo>/` for `https://<owner>.github.io/<repo>/`,
`/` for a custom domain.

**One-time owner step** (not automated, not done):

1. GitHub, the repository, **Settings → Pages → Build and deployment →
   Source: GitHub Actions**.
2. Run the **Pages** workflow (Actions → Pages → Run workflow), or push a
   change to the website.
3. Open the URL the deploy job prints and check the pages, both themes and
   a phone.

Until step 1, the build job fails at "Configure Pages" and nothing is
published.

**Custom domain:** only by explicit owner configuration. The repository has
no `CNAME` file; set the domain under Settings → Pages, then put the address
in `project.config.json` `websiteUrl` (it adds canonical links). The base path
follows automatically.

## Rules the site keeps

- No analytics, cookies, forms, fonts or scripts from anywhere; one inline
  script, allowed by hash. The output check enforces it.
- Synthetic content only: the screenshots are the generated demo data.
- Honest statuses: provider statuses, release state and planned features come
  from the repository's own records and are never stronger than those.
