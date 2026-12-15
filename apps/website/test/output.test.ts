// Build under a subpath to catch root-relative links and test the output checker.
import { cpSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { type BuildResult, buildSite } from '../src/build';
import { checkOutput, markdownAnchors } from '../src/check/output';
import { loadIdentity, readRepoFile } from '../src/data/repo';
import { SITE_SCRIPT, sha256Source } from '../src/render/csp';
import { MAKE_TARGETS } from '../src/render/pages/download';
import { NAV } from '../src/render/layout';

const BASE = '/project-site/';
let tmp: string;
let result: BuildResult;

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true, recursive: true })
    .filter((e) => e.isFile())
    .map((e) => relative(dir, join(e.parentPath, e.name)));
}

beforeAll(async () => {
  tmp = mkdtempSync(join(tmpdir(), 'offtray-website-'));
  result = await buildSite({ outDir: join(tmp, 'out'), stageDir: join(tmp, 'stage'), base: BASE });
});

afterAll(() => {
  if (tmp) rmSync(tmp, { recursive: true, force: true });
});

describe('built site', () => {
  it('has every page and no problems', () => {
    expect(result.problems).toEqual([]);
    expect(result.pages).toEqual(
      ['404.html', 'index.html', ...NAV.map((n) => `${n.path}index.html`)].sort(),
    );
  });

  it('ships no JavaScript files and no source maps', () => {
    const out = files(result.outDir);
    expect(out.filter((f) => /\.(m?js|map)$/.test(f))).toEqual([]);
    expect(out.filter((f) => f.endsWith('.css'))).toHaveLength(1);
  });

  it('includes the local social preview image for each page', () => {
    expect(files(result.outDir)).toContain('share.jpg');
    for (const file of result.pages) {
      const html = readFileSync(join(result.outDir, file), 'utf8');
      expect(html).toContain(
        `property="og:image" content="${loadIdentity().websiteUrl}/share.jpg"`,
      );
    }
  });

  it('references other origins only from anchors (independent of the checker)', () => {
    for (const file of files(result.outDir).filter((f) => f.endsWith('.html'))) {
      const html = readFileSync(join(result.outDir, file), 'utf8');
      for (const tag of html.matchAll(/<([a-zA-Z][\w-]*)\b([^>]*)>/g)) {
        if (tag[1]?.toLowerCase() === 'a') continue;
        // A canonical link names the site's own configured address; it is
        // never fetched.
        const canonical = (tag[2] ?? '').match(/^\s+rel="canonical"\s+href="([^"]*)"\/?$/);
        if (tag[1]?.toLowerCase() === 'link' && canonical) {
          const own = loadIdentity().websiteUrl;
          expect(own).not.toBe('');
          expect(canonical[1]?.startsWith(`${own}/`)).toBe(true);
          continue;
        }
        // Social previews may name only this page and our bundled image.
        const preview = (tag[2] ?? '').match(
          /^\s+property="og:(image|url)"\s+content="([^"]*)"\/?$/,
        );
        if (tag[1]?.toLowerCase() === 'meta' && preview) {
          const target = preview[1] === 'image' ? 'share.jpg' : file.replace(/index\.html$/, '');
          expect(preview[2]).toBe(`${loadIdentity().websiteUrl}/${target}`);
          continue;
        }
        // An SVG namespace is an identifier, never fetched.
        const attrs = (tag[2] ?? '').replace(/\sxmlns="http:\/\/www\.w3\.org\/2000\/svg"/, '');
        expect(`${file}: <${tag[1]}${attrs}>`).not.toMatch(
          /(?:https?:)?\/\/[a-z0-9.-]+\.[a-z]{2,}/i,
        );
      }
      expect(html).not.toMatch(/<form|<iframe|\sstyle="|\son[a-z]+="/i);
    }
    const css = files(result.outDir).find((f) => f.endsWith('.css')) ?? '';
    expect(readFileSync(join(result.outDir, css), 'utf8')).not.toMatch(/https?:|\/\/[a-z]/i);
  });

  it('allows exactly the site script by hash in every page', () => {
    const hash = sha256Source(SITE_SCRIPT);
    for (const page of result.pages) {
      const html = readFileSync(join(result.outDir, page), 'utf8');
      expect(html).toContain(`script-src ${hash.replace(/'/g, '&#x27;')}`);
      expect(html).toContain(`<script>${SITE_SCRIPT}</script>`);
      expect(html).not.toMatch(/unsafe-inline|unsafe-eval/);
    }
  });

  it('prefixes every internal URL with the base path', () => {
    const html = readFileSync(join(result.outDir, 'features/index.html'), 'utf8');
    for (const m of html.matchAll(/(?:href|src)="(\/[^"]*)"/g))
      expect(m[1]).toMatch(new RegExp(`^${BASE}`));
  });

  it('states the release status from the changelog and never invents a download', () => {
    const html = readFileSync(join(result.outDir, 'download/index.html'), 'utf8');
    const { latestRelease } = result.site.changelog;
    if (latestRelease) {
      expect(html).toContain(
        `${result.site.identity.repositoryUrl}/releases/tag/v${latestRelease.version}`,
      );
      expect(html).toContain(`Version ${latestRelease.version ?? ''}`);
    } else {
      expect(html).toContain('There is no prebuilt download yet.');
      expect(html).not.toContain('/releases/tag/');
      expect(html).not.toMatch(/\.(dmg|zip|tar\.gz|pkg)"/);
    }
    expect(readFileSync(join(result.outDir, 'index.html'), 'utf8')).toContain(
      result.site.identity.version,
    );
  });

  it('shows supported providers without internal statuses or unavailable services', () => {
    const html = readFileSync(join(result.outDir, 'providers/index.html'), 'utf8');
    for (const name of ['Gmail', 'iCloud Mail', 'Microsoft 365', 'IMAP', 'Fastmail']) {
      expect(html).toContain(name);
    }
    expect(html).not.toMatch(/fixture-tested|live-tested|implemented|POP3|Demo mailbox|planned/i);
  });

  it('shows only the Mac source distribution and Finder launcher', () => {
    const html = readFileSync(join(result.outDir, 'download/index.html'), 'utf8');
    expect(html).not.toMatch(/\bbeta\b|Docker|Linux|smartphone|\.(?:dmg|pkg)"/i);
    const { repositoryUrl, slug } = result.site.identity;
    const tap = new URL(repositoryUrl).pathname.slice(1);
    expect(html).toContain(`brew tap ${tap} ${repositoryUrl}.git`);
    expect(html).toContain(`brew trust --formula ${tap}/${slug}`);
    expect(html).toContain(`brew install ${tap}/${slug}`);
    expect(html).toContain(`${slug} --link`);
    const guide = readRepoFile('docs/getting-started/desktop-app.md');
    const commands = guide.match(/```sh\n(brew tap [^`]+)\n```/)?.[1];
    if (!commands) throw new Error('Missing Homebrew install commands in the desktop guide');
    expect(readRepoFile('README.md')).toContain(commands);
    const escaped = commands.replaceAll('&', '&amp;').replaceAll('>', '&gt;');
    expect(html).toContain(`<code>${escaped}</code>`);
    expect(readRepoFile(`Formula/${slug}.rb`)).toContain(`homepage "${repositoryUrl}"`);
  });

  it('only tells people to run make targets that exist', () => {
    const makefile = readRepoFile('Makefile');
    for (const target of [...MAKE_TARGETS, 'website']) {
      expect(makefile, target).toMatch(new RegExp(`^${target}:`, 'm'));
    }
  });
});

describe('output checker', () => {
  it('reports external loads, broken links, missing repository paths and unhashed scripts', () => {
    const copy = join(tmp, 'mutated');
    cpSync(result.outDir, copy, { recursive: true });
    const page = join(copy, 'faq/index.html');
    const repo = result.site.identity.repositoryUrl;
    const html = readFileSync(page, 'utf8').replace(
      '</main>',
      [
        '<script src="https://cdn.example.com/x.js"></script>',
        '<script>alert(1)</script>',
        '<img src="https://example.com/pixel.png" alt="">',
        '<img src="/project-site/assets/missing.png" alt="">',
        '<a href="/project-site/nowhere/">x</a>',
        '<a href="/project-site/security/#no-such-id">x</a>',
        `<a href="${repo}/blob/main/docs/no-such-file.md">x</a>`,
        `<a href="${repo}/blob/main/SECURITY.md#no-such-heading">x</a>`,
        `<a href="${repo}/tree/main/SECURITY.md">x</a>`,
        `<a href="${repo}/wiki">x</a>`,
        '<a href="http://example.com/">x</a>',
        '<p style="color:red" onclick="x()">x</p>',
        '<iframe src="/project-site/"></iframe>',
        '</main>',
      ].join(''),
    );
    writeFileSync(page, html);
    const messages = checkOutput({ outDir: copy, base: BASE, identity: result.site.identity }).map(
      (p) => p.message,
    );
    for (const expected of [
      /<script src> loads from another origin/,
      /external script/,
      /inline script 'sha256-.*' is not allowed/,
      /<img src> loads from another origin/,
      /<img src> does not resolve/,
      /broken internal link \/project-site\/nowhere\//,
      /no element #no-such-id in security\/index.html/,
      /repository path does not exist: docs\/no-such-file.md/,
      /no heading #no-such-heading in SECURITY.md/,
      /tree link to a file: SECURITY.md/,
      /unknown repository route/,
      /outbound link is not https/,
      /inline style attribute/,
      /inline event handler onclick/,
      /<iframe> is not allowed/,
    ]) {
      expect(
        messages.some((m) => expected.test(m)),
        String(expected),
      ).toBe(true);
    }
  });

  it('requires the CSP and its directives', () => {
    const copy = join(tmp, 'no-csp');
    cpSync(result.outDir, copy, { recursive: true });
    const page = join(copy, 'index.html');
    writeFileSync(
      page,
      readFileSync(page, 'utf8').replace(/<meta http-equiv="Content-Security-Policy"[^>]*>/, ''),
    );
    const problems = checkOutput({ outDir: copy, base: BASE, identity: result.site.identity });
    expect(problems).toContainEqual({
      file: 'index.html',
      message: 'expected one CSP meta element, found 0',
    });
  });

  it('computes GitHub heading anchors', () => {
    const anchors = markdownAnchors(
      '# Security policy\n## What to expect\n## What to expect\n### `code` and [link](x)\n```\n# not\n```\n',
    );
    expect([...anchors]).toEqual([
      'security-policy',
      'what-to-expect',
      'what-to-expect-1',
      'code-and-link',
    ]);
  });
});
