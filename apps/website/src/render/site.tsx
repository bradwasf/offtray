// Renders every page to a complete HTML document. Runs at build time only.
import type { ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { SiteData } from '../data/site';
import { type Ctx, Layout } from './layout';
import { Docs } from './pages/docs';
import { Download } from './pages/download';
import { Faq } from './pages/faq';
import { Features } from './pages/features';
import { Home } from './pages/home';
import { NotFound } from './pages/not-found';
import { Providers } from './pages/providers';
import { Releases } from './pages/releases';
import { Security } from './pages/security';

export interface PageDef {
  /** URL path below the base: `''` or `'features/'`; `'404.html'` for the error page. */
  readonly path: string;
  readonly title: string;
  readonly description: string;
  readonly render: (ctx: Ctx) => ReactElement;
}

export function pages(site: SiteData): PageDef[] {
  const name = site.identity.displayName;
  return [
    {
      path: '',
      title: 'own the client, own the data, keep your providers',
      description: `${name} is an open-source, self-hosted email client and sync engine: your mail stays with your providers, an encrypted copy stays on a machine you control.`,
      render: (ctx) => <Home ctx={ctx} />,
    },
    {
      path: 'features/',
      title: 'Features',
      description: `What ${name} does: a keyboard-first inbox, careful sending with undo, hostile-mail handling, private remote access and a small macOS app.`,
      render: (ctx) => <Features ctx={ctx} />,
    },
    {
      path: 'security/',
      title: 'Privacy and security',
      description: `What ${name} protects and what it does not: encryption at rest, request defences, hostile mail, post-quantum posture and known limitations.`,
      render: (ctx) => <Security ctx={ctx} />,
    },
    {
      path: 'providers/',
      title: 'Supported providers',
      description: `Mail providers ${name} supports, with honest statuses and the capabilities of each adapter.`,
      render: (ctx) => <Providers ctx={ctx} />,
    },
    {
      path: 'download/',
      title: 'Download',
      description: `How to get ${name}: release status, building from source, and install guides for the Mac app, the server and phones.`,
      render: (ctx) => <Download ctx={ctx} />,
    },
    {
      path: 'docs/',
      title: 'Documentation',
      description: `${name} documentation by topic, and how to contribute.`,
      render: (ctx) => <Docs ctx={ctx} />,
    },
    {
      path: 'releases/',
      title: 'Release history',
      description: `Every notable change to ${name}, from the changelog.`,
      render: (ctx) => <Releases ctx={ctx} />,
    },
    {
      path: 'faq/',
      title: 'FAQ',
      description: `Plain answers about ${name}: what it is, encryption, providers, platforms, remote access and privacy.`,
      render: (ctx) => <Faq ctx={ctx} />,
    },
    {
      path: '404.html',
      title: 'Page not found',
      description: 'This page does not exist.',
      render: (ctx) => <NotFound ctx={ctx} />,
    },
  ];
}

/** The output file for a page path: `features/` -> `features/index.html`. */
export function pageFile(path: string): string {
  if (path.endsWith('.html')) return path;
  return `${path}index.html`;
}

/** Renders all pages; keys are output file paths relative to the site root. */
export function renderSite(site: SiteData, license: string): Map<string, string> {
  const ctx: Ctx = { site, license, href: (path) => `${site.base}${path}` };
  const out = new Map<string, string>();
  for (const page of pages(site)) {
    const html = renderToStaticMarkup(
      <Layout ctx={ctx} path={page.path} title={page.title} description={page.description}>
        {page.render(ctx)}
      </Layout>,
    );
    out.set(pageFile(page.path), `<!doctype html>\n${html}\n`);
  }
  return out;
}
