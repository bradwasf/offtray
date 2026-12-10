import { CodeXml, Moon, Sun } from 'lucide-react';
import type { ReactNode } from 'react';
import type { SiteData } from '../data/site';
import { THEME_SCRIPT, contentSecurityPolicy } from './csp';
import { Icon, Out } from './ui';

/** What every page gets: the build-time data and a helper for internal links. */
export interface Ctx {
  readonly site: SiteData;
  /** Internal link: `''` is the home page, `'features/'` a section page. */
  readonly href: (path: string) => string;
  /** SPDX identifier of the project licence (root package.json). */
  readonly license: string;
}

export interface NavItem {
  readonly path: string;
  readonly label: string;
}

export const NAV: readonly NavItem[] = [
  { path: 'features/', label: 'Features' },
  { path: 'security/', label: 'Security' },
  { path: 'providers/', label: 'Providers' },
  { path: 'download/', label: 'Download' },
  { path: 'docs/', label: 'Docs' },
  { path: 'releases/', label: 'Releases' },
  { path: 'faq/', label: 'FAQ' },
];

export function Wordmark({ name }: { name: string }) {
  return (
    <span className="wordmark">
      <span aria-hidden="true">
        {name.toLowerCase()}
        <span className="wordmark__dot" />
      </span>
      <span className="visually-hidden">{name}</span>
    </span>
  );
}

export function Layout({
  ctx,
  path,
  title,
  description,
  children,
}: {
  ctx: Ctx;
  path: string;
  title: string;
  description: string;
  children: ReactNode;
}) {
  const { identity } = ctx.site;
  const name = identity.displayName;
  const fullTitle = path === '' ? `${name}: ${title}` : `${title} · ${name}`;
  const canonical = identity.websiteUrl ? `${identity.websiteUrl}/${path}` : undefined;
  const released = ctx.site.changelog.latestRelease;
  return (
    <html lang="en">
      <head>
        <meta charSet="utf-8" />
        <meta httpEquiv="Content-Security-Policy" content={contentSecurityPolicy()} />
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <meta name="referrer" content="no-referrer" />
        <meta name="color-scheme" content="dark light" />
        <meta name="theme-color" media="(prefers-color-scheme: dark)" content="#0b0c0e" />
        <meta name="theme-color" media="(prefers-color-scheme: light)" content="#ffffff" />
        <title>{fullTitle}</title>
        <meta name="description" content={description} />
        {canonical ? <link rel="canonical" href={canonical} /> : null}
        <link rel="icon" type="image/png" sizes="32x32" href="/icons/favicon-32.png" />
        <link rel="apple-touch-icon" sizes="180x180" href="/icons/apple-touch-icon.png" />
        <link rel="stylesheet" href="/site.css" />
        <script dangerouslySetInnerHTML={{ __html: THEME_SCRIPT }} />
      </head>
      <body>
        <a className="skip-link" href="#main">
          Skip to content
        </a>
        <header className="site-header">
          <div className="container site-header__inner">
            <a className="brand" href={ctx.href('')} aria-label={`${name} home`}>
              <Wordmark name={name} />
            </a>
            <nav className="site-nav" aria-label="Main">
              <ul>
                {NAV.map((item) => (
                  <li key={item.path}>
                    <a
                      href={ctx.href(item.path)}
                      aria-current={item.path === path ? 'page' : undefined}
                    >
                      {item.label}
                    </a>
                  </li>
                ))}
              </ul>
            </nav>
            <div className="site-header__tools">
              <a
                className="icon-link"
                href={identity.repositoryUrl}
                aria-label="Source code on GitHub"
              >
                <Icon icon={CodeXml} size={18} />
              </a>
              <button
                type="button"
                id="theme-toggle"
                className="icon-link"
                hidden
                aria-label="Switch theme"
              >
                <span className="theme-icon theme-icon--to-light">
                  <Icon icon={Sun} size={18} />
                </span>
                <span className="theme-icon theme-icon--to-dark">
                  <Icon icon={Moon} size={18} />
                </span>
              </button>
            </div>
          </div>
        </header>
        <main id="main" tabIndex={-1}>
          {children}
        </main>
        <footer className="site-footer">
          <div className="container site-footer__inner">
            <div className="site-footer__brand">
              <Wordmark name={name} />
              <p>
                {released
                  ? `Latest release ${released.version ?? ''}.`
                  : `Version ${identity.version} in development; no release yet.`}{' '}
                Open source under the <a href={ctx.site.repo('LICENSE')}>{ctx.license} license</a>.
                © {identity.copyrightHolder}.
              </p>
            </div>
            <nav aria-label="Footer">
              <ul className="site-footer__links">
                <li>
                  <Out href={identity.repositoryUrl}>Source code</Out>
                </li>
                <li>
                  <Out href={ctx.site.repo('CONTRIBUTING.md')}>Contributing</Out>
                </li>
                <li>
                  <Out href={ctx.site.repo('SECURITY.md')}>Report a vulnerability</Out>
                </li>
                <li>
                  <a href={ctx.href('releases/')}>Release history</a>
                </li>
              </ul>
            </nav>
            <p className="site-footer__privacy">
              <strong>No tracking.</strong> This site is static pages only: no cookies, no
              analytics, no forms and nothing loaded from other servers. It never sees your mail,
              your server or your accounts. If you use the theme switch, your choice is kept in this
              browser only.
            </p>
          </div>
        </footer>
      </body>
    </html>
  );
}
