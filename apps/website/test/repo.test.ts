import { describe, expect, it } from 'vitest';
import {
  SiteDataError,
  githubUrl,
  loadIdentity,
  parseIdentity,
  readRepoFile,
  resolveFromDoc,
} from '../src/data/repo';
import { loadSiteData, normalizeBase, parseCryptoTable, parseDocsIndex } from '../src/data/site';

const config = (over: Record<string, unknown>) =>
  JSON.stringify({
    slug: 'offtray',
    displayName: 'Offtray',
    version: '0.1.0',
    copyrightHolder: 'The contributors',
    repositoryUrl: 'https://github.com/example/offtray',
    websiteUrl: '',
    ...over,
  });

describe('identity', () => {
  it('comes from project.config.json', () => {
    const raw = JSON.parse(readRepoFile('project.config.json')) as Record<string, string>;
    const identity = loadIdentity();
    expect(identity.displayName).toBe(raw.displayName);
    expect(identity.version).toBe(raw.version);
    expect(identity.repositoryUrl).toBe(raw.repositoryUrl?.replace(/\/+$/, ''));
  });

  it('validates the values it uses', () => {
    expect(
      parseIdentity(config({ repositoryUrl: 'https://github.com/example/offtray/' })).repositoryUrl,
    ).toBe('https://github.com/example/offtray');
    expect(() => parseIdentity(config({ repositoryUrl: 'http://github.com/a/b' }))).toThrow(
      SiteDataError,
    );
    expect(() => parseIdentity(config({ repositoryUrl: 'https://example.com/a/b' }))).toThrow(
      SiteDataError,
    );
    expect(() => parseIdentity(config({ websiteUrl: 'http://example.com' }))).toThrow(
      SiteDataError,
    );
    expect(parseIdentity(config({ websiteUrl: 'https://mail.example.org/' })).websiteUrl).toBe(
      'https://mail.example.org',
    );
    expect(() => parseIdentity(config({ version: 'latest' }))).toThrow(SiteDataError);
    expect(() => parseIdentity(config({ displayName: undefined }))).toThrow(SiteDataError);
  });
});

describe('repository links', () => {
  const identity = loadIdentity();

  it('uses blob for files and tree for directories, and refuses missing paths', () => {
    expect(githubUrl(identity, 'SECURITY.md')).toBe(
      `${identity.repositoryUrl}/blob/main/SECURITY.md`,
    );
    expect(githubUrl(identity, 'docs/security')).toBe(
      `${identity.repositoryUrl}/tree/main/docs/security`,
    );
    expect(githubUrl(identity, 'docs/README.md#x')).toBe(
      `${identity.repositoryUrl}/blob/main/docs/README.md#x`,
    );
    expect(githubUrl(identity, '')).toBe(identity.repositoryUrl);
    expect(() => githubUrl(identity, 'docs/does-not-exist.md')).toThrow(SiteDataError);
    expect(() => githubUrl(identity, '../outside')).toThrow(SiteDataError);
  });

  it('resolves links relative to the document they appear in', () => {
    expect(resolveFromDoc('docs/providers/README.md', '../security/README.md#top')).toBe(
      'docs/security/README.md#top',
    );
    expect(resolveFromDoc('CHANGELOG.md', 'docs/x.md')).toBe('docs/x.md');
    expect(resolveFromDoc('docs/README.md', '#section')).toBe('docs/README.md#section');
  });
});

describe('site data', () => {
  it('normalizes the base path', () => {
    expect(normalizeBase(undefined)).toBe('/');
    expect(normalizeBase('')).toBe('/');
    expect(normalizeBase('/')).toBe('/');
    expect(normalizeBase('/offtray')).toBe('/offtray/');
    expect(normalizeBase('offtray/')).toBe('/offtray/');
    expect(normalizeBase('/a/b/')).toBe('/a/b/');
    expect(() => normalizeBase('https://example.com/')).toThrow();
    expect(() => normalizeBase('/a b/')).toThrow();
    expect(() => normalizeBase('/../x')).toThrow();
  });

  it('reads the documentation index and the cryptography table', () => {
    const identity = loadIdentity();
    const docs = parseDocsIndex(readRepoFile('docs/README.md'), identity);
    expect(docs.length).toBeGreaterThanOrEqual(5);
    const crypto = parseCryptoTable(readRepoFile('docs/architecture/ARCHITECTURE.md'), identity);
    expect(crypto.headers).toHaveLength(3);
    expect(crypto.rows.length).toBeGreaterThanOrEqual(5);
  });

  it('links optional guides only when they exist in the checkout', () => {
    const site = loadSiteData();
    expect(site.repoIfPresent('docs/getting-started/quickstart.md')).toMatch(/quickstart\.md$/);
    expect(site.repoIfPresent('docs/not-a-real-guide.md')).toBeUndefined();
  });
});
