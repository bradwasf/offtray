// Where the website reads its facts from: the repository it is built in.
// Identity comes from project.config.json; nothing here is hard-coded.
import { existsSync, readFileSync, statSync } from 'node:fs';
import { dirname, join, normalize, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const WEBSITE_DIR = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
export const REPO_ROOT = resolve(WEBSITE_DIR, '../..');

/**
 * The branch GitHub links point at. Documentation links on the site always
 * describe the current development state, like the repository's README.
 */
export const DEFAULT_BRANCH = 'main';

export interface Identity {
  readonly slug: string;
  readonly displayName: string;
  readonly version: string;
  readonly copyrightHolder: string;
  /** `https://github.com/<owner>/<repo>`, no trailing slash. */
  readonly repositoryUrl: string;
  /** Empty until the owner configures a public website address. */
  readonly websiteUrl: string;
}

export class SiteDataError extends Error {
  override name = 'SiteDataError';
}

function requireString(value: unknown, key: string): string {
  if (typeof value !== 'string') throw new SiteDataError(`project.config.json: ${key} is missing`);
  return value;
}

export function parseIdentity(json: string): Identity {
  const raw = JSON.parse(json) as Record<string, unknown>;
  const repositoryUrl = requireString(raw.repositoryUrl, 'repositoryUrl').replace(/\/+$/, '');
  if (!/^https:\/\/github\.com\/[\w.-]+\/[\w.-]+$/.test(repositoryUrl)) {
    throw new SiteDataError(
      'project.config.json: repositoryUrl must be https://github.com/<owner>/<repo>',
    );
  }
  const websiteUrl = requireString(raw.websiteUrl ?? '', 'websiteUrl').replace(/\/+$/, '');
  if (websiteUrl !== '' && !/^https:\/\/[^\s/?#]+(\/[^\s?#]*)?$/.test(websiteUrl)) {
    throw new SiteDataError('project.config.json: websiteUrl must be empty or an https:// URL');
  }
  const version = requireString(raw.version, 'version');
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version)) {
    throw new SiteDataError('project.config.json: version is not a semantic version');
  }
  return {
    slug: requireString(raw.slug, 'slug'),
    displayName: requireString(raw.displayName, 'displayName'),
    version,
    copyrightHolder: requireString(raw.copyrightHolder, 'copyrightHolder'),
    repositoryUrl,
    websiteUrl,
  };
}

export function readRepoFile(path: string): string {
  return readFileSync(join(REPO_ROOT, path), 'utf8');
}

export function loadIdentity(): Identity {
  return parseIdentity(readRepoFile('project.config.json'));
}

/** Normalizes a repository-relative path; throws if it escapes the repository. */
export function repoPath(path: string): string {
  const clean = normalize(path).split(sep).join('/').replace(/\/+$/, '');
  if (clean === '..' || clean.startsWith('../') || clean.startsWith('/')) {
    throw new SiteDataError(`path outside the repository: ${path}`);
  }
  return clean === '.' ? '' : clean;
}

export type RepoEntry = 'file' | 'dir' | undefined;

export function repoEntry(path: string, root = REPO_ROOT): RepoEntry {
  const full = join(root, repoPath(path));
  if (!existsSync(full)) return undefined;
  return statSync(full).isDirectory() ? 'dir' : 'file';
}

/**
 * The GitHub URL of a file or directory in this repository. Throws when the
 * path does not exist, so the site can never link to a document that is not
 * in the tree it was built from.
 */
export function githubUrl(identity: Identity, path: string, root = REPO_ROOT): string {
  const [target = '', fragment] = path.split('#', 2);
  const clean = repoPath(target);
  const kind = repoEntry(clean, root);
  if (!kind) throw new SiteDataError(`linked repository path does not exist: ${clean}`);
  const url =
    clean === ''
      ? identity.repositoryUrl
      : `${identity.repositoryUrl}/${kind === 'dir' ? 'tree' : 'blob'}/${DEFAULT_BRANCH}/${clean}`;
  return fragment ? `${url}#${fragment}` : url;
}

/** Resolves a link written in a Markdown file to a repository path. */
export function resolveFromDoc(docPath: string, href: string): string {
  const [target = '', fragment] = href.split('#', 2);
  const joined = target === '' ? docPath : join(dirname(docPath), target);
  const clean = repoPath(relative('.', joined) || '.');
  return fragment ? `${clean}#${fragment}` : clean;
}
