// Checks a built site: every page carries a strict CSP that allows exactly
// its inline script, nothing is loaded from another origin, every internal
// link and asset resolves (fragments included), and every link into the
// GitHub repository names a file or directory that exists in this checkout.
// No network access: external links are classified, never fetched.
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { type DefaultTreeAdapterMap, parse } from 'parse5';
import { DEFAULT_BRANCH, type Identity, REPO_ROOT } from '../data/repo';

type Node = DefaultTreeAdapterMap['node'];
type Element = DefaultTreeAdapterMap['element'];

export interface OutputProblem {
  readonly file: string;
  readonly message: string;
}

export interface CheckOptions {
  readonly outDir: string;
  /** `/` or `/<path>/`, as the site was built. */
  readonly base: string;
  readonly identity: Identity;
  readonly repoRoot?: string;
}

/** A placeholder origin for resolving URLs; never contacted. */
const SITE_ORIGIN = 'https://site.invalid';

/** Elements and attributes that make the browser fetch something. */
const RESOURCE_ATTRS: Record<string, readonly string[]> = {
  img: ['src', 'srcset'],
  source: ['src', 'srcset'],
  script: ['src'],
  video: ['src', 'poster'],
  audio: ['src'],
  track: ['src'],
  input: ['src'],
};
const FORBIDDEN_ELEMENTS = new Set([
  'iframe',
  'frame',
  'object',
  'embed',
  'form',
  'base',
  'style',
  'applet',
  'portal',
]);
const ALLOWED_SOURCES = /^(?:'self'|'none'|'sha(?:256|384|512)-[A-Za-z0-9+/]+={0,2}')$/;
/** Routes of the repository on GitHub that exist without being files in it. */
const RELEASE_TAG_ROUTE = /^\/releases\/tag\/v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

function walk(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walk(full));
    else out.push(full);
  }
  return out;
}

const toPosix = (p: string) => p.split(sep).join('/');

function attr(el: Element, name: string): string | undefined {
  return el.attrs.find((a) => a.name === name)?.value;
}

function* elements(node: Node): Generator<Element> {
  if ('tagName' in node) yield node;
  const children = 'childNodes' in node ? node.childNodes : [];
  for (const child of children) yield* elements(child);
  if ('content' in node && node.content) yield* elements(node.content);
}

function textOf(el: Element): string {
  return el.childNodes.map((c) => ('value' in c && c.nodeName === '#text' ? c.value : '')).join('');
}

export function parseCsp(policy: string): Map<string, string[]> {
  const map = new Map<string, string[]>();
  for (const part of policy.split(';')) {
    const [name, ...values] = part.trim().split(/\s+/);
    if (name) map.set(name.toLowerCase(), values);
  }
  return map;
}

const sha256 = (s: string) => `'sha256-${createHash('sha256').update(s, 'utf8').digest('base64')}'`;

/** GitHub's heading anchors for a Markdown file (approximation of its slugger). */
export function markdownAnchors(markdown: string): Set<string> {
  const anchors = new Set<string>();
  const counts = new Map<string, number>();
  let inFence = false;
  for (const line of markdown.split(/\r?\n/)) {
    if (/^\s*```/.test(line)) inFence = !inFence;
    if (inFence) continue;
    const m = /^#{1,6}\s+(.*?)\s*#*\s*$/.exec(line);
    if (m) {
      const text = (m[1] ?? '')
        .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
        .replace(/[`*_]/g, '')
        .toLowerCase();
      const slug = text.replace(/[^\p{L}\p{N}\s_-]/gu, '').replace(/\s/g, '-');
      const n = counts.get(slug) ?? 0;
      counts.set(slug, n + 1);
      anchors.add(n === 0 ? slug : `${slug}-${n}`);
    }
    for (const a of line.matchAll(/<a\s+(?:id|name)="([^"]+)"/g)) anchors.add(a[1] ?? '');
  }
  return anchors;
}

export function checkOutput(options: CheckOptions): OutputProblem[] {
  const { outDir, base, identity } = options;
  const repoRoot = options.repoRoot ?? REPO_ROOT;
  const problems: OutputProblem[] = [];
  const files = new Set(walk(outDir).map((f) => toPosix(relative(outDir, f))));
  const pageIds = new Map<string, Set<string>>();
  const anchorChecks: { file: string; target: string; fragment: string }[] = [];
  const mdAnchors = new Map<string, Set<string>>();

  /** Maps a same-origin pathname to an output file, or undefined. */
  const localFile = (pathname: string): string | undefined => {
    if (!pathname.startsWith(base)) return undefined;
    let p = decodeURIComponent(pathname.slice(base.length));
    if (p === '' || p.endsWith('/')) p = `${p}index.html`;
    if (files.has(p)) return p;
    if (files.has(`${p}/index.html`)) return `${p}/index.html`;
    return undefined;
  };

  const checkRepoLink = (file: string, url: URL) => {
    const rest = url.pathname.slice(new URL(identity.repositoryUrl).pathname.length);
    if (rest === '' || RELEASE_TAG_ROUTE.test(rest)) return;
    const m = new RegExp(`^/(blob|tree)/${DEFAULT_BRANCH}/(.+)$`).exec(rest);
    if (!m) {
      problems.push({ file, message: `link to an unknown repository route: ${url.href}` });
      return;
    }
    const path = decodeURIComponent(m[2] ?? '');
    const full = join(repoRoot, path);
    if (path.split('/').includes('..') || !existsSync(full)) {
      problems.push({ file, message: `repository path does not exist: ${path}` });
      return;
    }
    const isDir = statSync(full).isDirectory();
    if ((m[1] === 'tree') !== isDir) {
      problems.push({
        file,
        message: `${m[1]} link to a ${isDir ? 'directory' : 'file'}: ${path}`,
      });
      return;
    }
    const fragment = url.hash.slice(1);
    if (fragment && !isDir && path.endsWith('.md')) {
      let anchors = mdAnchors.get(path);
      if (!anchors) {
        anchors = markdownAnchors(readFileSync(full, 'utf8'));
        mdAnchors.set(path, anchors);
      }
      if (!anchors.has(decodeURIComponent(fragment))) {
        problems.push({ file, message: `no heading #${fragment} in ${path}` });
      }
    }
  };

  /** A URL the page loads (not navigates to): must be a file of this site. */
  const checkResource = (file: string, pageUrl: URL, raw: string, what: string) => {
    let url: URL;
    try {
      url = new URL(raw.trim(), pageUrl);
    } catch {
      problems.push({ file, message: `${what}: unparseable URL ${raw}` });
      return;
    }
    if (url.origin !== SITE_ORIGIN) {
      problems.push({ file, message: `${what} loads from another origin: ${raw}` });
    } else if (!localFile(url.pathname)) {
      problems.push({ file, message: `${what} does not resolve: ${raw}` });
    }
  };

  for (const file of [...files].filter((f) => f.endsWith('.html')).sort()) {
    const html = readFileSync(join(outDir, file), 'utf8');
    const doc = parse(html);
    const pageUrl = new URL(`${base}${file.replace(/index\.html$/, '')}`, SITE_ORIGIN);
    const ids = new Set<string>();
    pageIds.set(file, ids);
    const all = [...elements(doc)];

    const csps = all.filter(
      (el) =>
        el.tagName === 'meta' &&
        attr(el, 'http-equiv')?.toLowerCase() === 'content-security-policy',
    );
    const [cspEl] = csps;
    let scriptSources: string[] = [];
    if (csps.length !== 1 || !cspEl) {
      problems.push({ file, message: `expected one CSP meta element, found ${csps.length}` });
    } else {
      const firstLoad = all.findIndex((el) => el.tagName === 'script' || el.tagName === 'link');
      if (firstLoad >= 0 && firstLoad < all.indexOf(cspEl)) {
        problems.push({ file, message: 'CSP meta element comes after a script or link' });
      }
      const csp = parseCsp(attr(cspEl, 'content') ?? '');
      const expect = (name: string, value: string) => {
        if ((csp.get(name) ?? []).join(' ') !== value) {
          problems.push({ file, message: `CSP ${name} must be ${value}` });
        }
      };
      expect('default-src', "'self'");
      expect('object-src', "'none'");
      expect('base-uri', "'none'");
      expect('form-action', "'none'");
      for (const [name, values] of csp) {
        for (const v of values) {
          if (!ALLOWED_SOURCES.test(v)) problems.push({ file, message: `CSP ${name} allows ${v}` });
        }
      }
      scriptSources = csp.get('script-src') ?? csp.get('default-src') ?? [];
    }

    for (const el of all) {
      const id = attr(el, 'id');
      if (id !== undefined) {
        if (ids.has(id)) problems.push({ file, message: `duplicate id "${id}"` });
        ids.add(id);
      }
      for (const a of el.attrs) {
        if (/^on/i.test(a.name))
          problems.push({ file, message: `inline event handler ${a.name} on <${el.tagName}>` });
        if (a.name === 'style')
          problems.push({ file, message: `inline style attribute on <${el.tagName}>` });
      }
      if (FORBIDDEN_ELEMENTS.has(el.tagName)) {
        problems.push({ file, message: `<${el.tagName}> is not allowed` });
      }
      if (el.tagName === 'meta' && attr(el, 'http-equiv')?.toLowerCase() === 'refresh') {
        problems.push({ file, message: 'meta refresh is not allowed' });
      }
      if (el.tagName === 'script') {
        if (attr(el, 'src') === undefined) {
          const hash = sha256(textOf(el));
          if (!scriptSources.includes(hash)) {
            problems.push({ file, message: `inline script ${hash} is not allowed by the CSP` });
          }
        } else if (!scriptSources.includes("'self'")) {
          problems.push({
            file,
            message: 'external script, but the CSP allows only hashed inline scripts',
          });
        }
      }
      for (const name of RESOURCE_ATTRS[el.tagName] ?? []) {
        const value = attr(el, name);
        if (value === undefined) continue;
        const urls =
          name === 'srcset' ? value.split(',').map((c) => c.trim().split(/\s+/)[0] ?? '') : [value];
        for (const u of urls) checkResource(file, pageUrl, u, `<${el.tagName} ${name}>`);
      }
      if (el.tagName === 'link') {
        const rel = (attr(el, 'rel') ?? '').toLowerCase();
        const href = attr(el, 'href') ?? '';
        if (rel === 'canonical') {
          if (!identity.websiteUrl || !href.startsWith(`${identity.websiteUrl}/`)) {
            problems.push({
              file,
              message: `canonical link outside the configured website: ${href}`,
            });
          }
        } else {
          checkResource(file, pageUrl, href, `<link rel=${rel}>`);
        }
      }
      if (el.tagName === 'a') {
        const href = attr(el, 'href');
        if (href === undefined) continue;
        let url: URL;
        try {
          url = new URL(href, pageUrl);
        } catch {
          problems.push({ file, message: `unparseable link ${href}` });
          continue;
        }
        if (url.origin === SITE_ORIGIN) {
          const target = localFile(url.pathname);
          if (!target) problems.push({ file, message: `broken internal link ${href}` });
          else if (url.hash.length > 1)
            anchorChecks.push({ file, target, fragment: url.hash.slice(1) });
        } else if (url.protocol !== 'https:') {
          problems.push({ file, message: `outbound link is not https: ${href}` });
        } else if (
          url.href === identity.repositoryUrl ||
          url.href.startsWith(`${identity.repositoryUrl}/`)
        ) {
          checkRepoLink(file, url);
        }
      }
    }
  }

  for (const { file, target, fragment } of anchorChecks) {
    if (!pageIds.get(target)?.has(decodeURIComponent(fragment))) {
      problems.push({ file, message: `no element #${fragment} in ${target}` });
    }
  }

  for (const file of [...files].filter((f) => f.endsWith('.css'))) {
    const css = readFileSync(join(outDir, file), 'utf8');
    const cssUrl = new URL(`${base}${file}`, SITE_ORIGIN);
    if (/@import/i.test(css)) problems.push({ file, message: '@import left in built CSS' });
    for (const m of css.matchAll(/url\(\s*(['"]?)([^'")]+)\1\s*\)/g)) {
      const u = m[2] ?? '';
      if (u.startsWith('#') || u.startsWith('data:')) {
        if (u.startsWith('data:'))
          problems.push({ file, message: 'data: URL in CSS (blocked by the CSP)' });
        continue;
      }
      checkResource(file, cssUrl, u, 'CSS url()');
    }
  }

  return problems;
}
