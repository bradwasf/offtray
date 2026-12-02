// Everything the pages need, read from the repository at build time.
import { type Changelog, parseChangelog } from './changelog';
import { type Inline, parseInline, parseTables, repoLinkResolver, section } from './markdown';
import { PROVIDERS_DOC, type ProviderMatrix, parseProviderMatrix } from './providers';
import {
  type Identity,
  REPO_ROOT,
  SiteDataError,
  githubUrl,
  loadIdentity,
  readRepoFile,
  repoEntry,
} from './repo';

export interface DocsSection {
  readonly title: readonly Inline[];
  readonly description: readonly Inline[];
}

export interface InlineTable {
  readonly headers: readonly string[];
  readonly rows: readonly (readonly (readonly Inline[])[])[];
}

export const ARCHITECTURE_DOC = 'docs/architecture/ARCHITECTURE.md';

export interface SiteData {
  readonly identity: Identity;
  /** Path prefix the site is served under: `/` or `/<repo>/`. */
  readonly base: string;
  readonly providers: ProviderMatrix;
  readonly changelog: Changelog;
  readonly docs: readonly DocsSection[];
  /** The cryptography and post-quantum table of the binding architecture. */
  readonly crypto: InlineTable;
  /** GitHub URL for a repository path; throws if the path does not exist. */
  readonly repo: (path: string) => string;
  /** GitHub URL for a repository path, or `undefined` if it is not in this tree. */
  readonly repoIfPresent: (path: string) => string | undefined;
}

/** Accepts `''`, `/`, `/offtray`, `/offtray/`; returns `/` or `/offtray/`. */
export function normalizeBase(base: string | undefined): string {
  const trimmed = (base ?? '').trim();
  if (trimmed === '' || trimmed === '/') return '/';
  const valid = /^\/?[A-Za-z0-9._~-]+(\/[A-Za-z0-9._~-]+)*\/?$/.test(trimmed);
  if (!valid || trimmed.split('/').some((seg) => seg === '.' || seg === '..')) {
    throw new SiteDataError(`invalid base path "${base}": use / or /<path>/`);
  }
  return `/${trimmed.replace(/^\/+|\/+$/g, '')}/`;
}

export function parseDocsIndex(markdown: string, identity: Identity, root?: string): DocsSection[] {
  const resolve = repoLinkResolver(identity, 'docs/README.md', root);
  const [table] = parseTables(markdown);
  if (!table) throw new SiteDataError('docs/README.md: no section table');
  return table.rows.map((row) => ({
    title: parseInline(row[0] ?? '', resolve),
    description: parseInline(row[1] ?? '', resolve),
  }));
}

/** The table under ARCHITECTURE.md's "Cryptography and post-quantum posture". */
export function parseCryptoTable(markdown: string, identity: Identity, root?: string): InlineTable {
  const resolve = repoLinkResolver(identity, ARCHITECTURE_DOC, root);
  const tables = parseTables(section(markdown, 'Cryptography and post-quantum posture'));
  const [table] = tables;
  if (tables.length !== 1 || !table || table.headers.length !== 3) {
    throw new SiteDataError(`${ARCHITECTURE_DOC}: expected one three-column cryptography table`);
  }
  return {
    headers: table.headers,
    rows: table.rows.map((row) => row.map((cell) => parseInline(cell, resolve))),
  };
}

export function loadSiteData(options: { base?: string; root?: string } = {}): SiteData {
  const root = options.root ?? REPO_ROOT;
  const identity = loadIdentity();
  const repo = (path: string) => githubUrl(identity, path, root);
  return {
    identity,
    base: normalizeBase(options.base),
    providers: parseProviderMatrix(
      readRepoFile(PROVIDERS_DOC),
      repoLinkResolver(identity, PROVIDERS_DOC, root),
    ),
    changelog: parseChangelog(
      readRepoFile('CHANGELOG.md'),
      repoLinkResolver(identity, 'CHANGELOG.md', root),
    ),
    docs: parseDocsIndex(readRepoFile('docs/README.md'), identity, root),
    crypto: parseCryptoTable(readRepoFile(ARCHITECTURE_DOC), identity, root),
    repo,
    repoIfPresent: (path) => (repoEntry(path.split('#')[0] ?? '', root) ? repo(path) : undefined),
  };
}
