#!/usr/bin/env node
// Verifies relative links in every Markdown file of the repository.
//
//   node scripts/check-links.mjs [--verbose]
//
// Checks inline links and images, reference definitions and HTML href/src
// attributes. A relative target must exist (file or directory); a fragment
// pointing into a Markdown file must match one of its headings (GitHub slug
// rules) or an explicit HTML id/name anchor. External URLs (any scheme) are
// not fetched: this script makes no network requests. Exits 1 on any broken
// link. Files under .private/, node_modules/ and build output are never read.
import { execFileSync } from 'node:child_process';
import console from 'node:console';
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const verbose = process.argv.includes('--verbose');

const EXCLUDED_DIRS = new Set([
  '.git',
  '.private',
  'node_modules',
  'target',
  'dist',
  'build',
  '.build',
  'coverage',
  'DerivedData',
  'playwright-report',
  'test-results',
  '.cache',
  '.claude',
  '.t3',
]);

function isExcluded(relPath) {
  return relPath.split(/[\\/]/).some((part) => EXCLUDED_DIRS.has(part));
}

/** Markdown files git would publish (tracked + untracked, not ignored); falls back to a walk. */
function markdownFiles() {
  try {
    const out = execFileSync('git', ['ls-files', '-co', '--exclude-standard', '-z'], {
      cwd: root,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    return out
      .split('\0')
      .filter((f) => f.endsWith('.md') && !isExcluded(f) && existsSync(join(root, f)));
  } catch {
    const files = [];
    const walk = (dir) => {
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const abs = join(dir, entry.name);
        const rel = relative(root, abs);
        if (isExcluded(rel)) continue;
        if (entry.isDirectory()) walk(abs);
        else if (entry.name.endsWith('.md')) files.push(rel);
      }
    };
    walk(root);
    return files;
  }
}

/** Removes fenced code blocks and inline code spans, keeping line count. */
function stripCode(text) {
  const lines = text.split('\n');
  let fence = null;
  const kept = lines.map((line) => {
    const m = /^\s*(`{3,}|~{3,})/.exec(line);
    if (fence) {
      if (m && m[1][0] === fence[0] && m[1].length >= fence.length) fence = null;
      return '';
    }
    if (m) {
      fence = m[1];
      return '';
    }
    return line.replace(/(`+)(?:(?!\1).)+?\1/g, (s) => ' '.repeat(s.length));
  });
  return kept.join('\n');
}

/** GitHub-style heading anchors for a Markdown document. */
const anchorCache = new Map();
function anchorsOf(absFile) {
  if (anchorCache.has(absFile)) return anchorCache.get(absFile);
  const text = readFileSync(absFile, 'utf8');
  const anchors = new Set();
  const counts = new Map();
  for (const line of stripCode(text).split('\n')) {
    const h = /^\s{0,3}#{1,6}\s+(.*?)\s*#*\s*$/.exec(line);
    if (h) {
      const base = h[1]
        .replace(/<[^>]+>/g, '')
        .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
        .toLowerCase()
        .replace(/[^\p{L}\p{N}\s_-]/gu, '')
        .replace(/\s/g, '-');
      const n = counts.get(base) ?? 0;
      counts.set(base, n + 1);
      anchors.add(n === 0 ? base : `${base}-${n}`);
    }
    for (const m of line.matchAll(/<a\s+[^>]*(?:id|name)="([^"]+)"/gi)) anchors.add(m[1]);
  }
  anchorCache.set(absFile, anchors);
  return anchors;
}

function extractTargets(text) {
  const targets = [];
  const lines = stripCode(text).split('\n');
  lines.forEach((line, i) => {
    const lineNo = i + 1;
    // Inline links and images: [text](target "title") / ![alt](<target>)
    for (const m of line.matchAll(
      /!?\[(?:[^\]\\]|\\.)*\]\(\s*(<[^>]*>|[^)\s]+)(?:\s+"[^"]*")?\s*\)/g,
    )) {
      targets.push({ target: m[1].replace(/^<|>$/g, ''), line: lineNo });
    }
    // Reference definitions: [id]: target
    const ref = /^\s{0,3}\[[^\]]+\]:\s*(<[^>]*>|\S+)/.exec(line);
    if (ref) targets.push({ target: ref[1].replace(/^<|>$/g, ''), line: lineNo });
    // HTML attributes
    for (const m of line.matchAll(/\b(?:href|src)="([^"]+)"/g)) {
      targets.push({ target: m[1], line: lineNo });
    }
  });
  return targets;
}

const files = markdownFiles();
const problems = [];
let checked = 0;

for (const file of files) {
  const abs = join(root, file);
  const text = readFileSync(abs, 'utf8');
  for (const { target, line } of extractTargets(text)) {
    if (/^[a-z][a-z0-9+.-]*:/i.test(target)) continue; // http:, https:, mailto:, ...
    if (target.startsWith('//')) continue;
    checked++;
    const [rawPath, fragment] = target.split('#', 2);
    let pathPart;
    try {
      pathPart = decodeURIComponent(rawPath.split('?')[0]);
    } catch {
      problems.push(`${file}:${line}: undecodable link target ${target}`);
      continue;
    }
    let resolved;
    if (pathPart === '') {
      resolved = abs;
    } else if (pathPart.startsWith('/')) {
      resolved = join(root, pathPart);
    } else {
      resolved = resolve(dirname(abs), pathPart);
    }
    if (!(resolved === root || resolved.startsWith(root + sep))) {
      problems.push(`${file}:${line}: link leaves the repository: ${target}`);
      continue;
    }
    if (isExcluded(relative(root, resolved))) {
      problems.push(`${file}:${line}: link into an excluded or private path: ${target}`);
      continue;
    }
    if (!existsSync(resolved)) {
      problems.push(`${file}:${line}: missing target ${target}`);
      continue;
    }
    if (fragment && resolved.endsWith('.md') && statSync(resolved).isFile()) {
      if (!anchorsOf(resolved).has(fragment.toLowerCase()) && !anchorsOf(resolved).has(fragment)) {
        problems.push(
          `${file}:${line}: missing anchor #${fragment} in ${relative(root, resolved)}`,
        );
      }
    }
    if (verbose) console.log(`ok ${file}:${line} -> ${target}`);
  }
}

if (problems.length > 0) {
  console.error(`check-links: ${problems.length} broken link(s) in ${files.length} file(s):`);
  for (const p of problems) console.error(`  ${p}`);
  process.exit(1);
}
console.log(`check-links: ${checked} relative link(s) in ${files.length} Markdown file(s) OK`);
