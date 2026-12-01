#!/usr/bin/env node
// Generates THIRD_PARTY_NOTICES.md from the dependency graphs of what Offtray ships.
//
//   node scripts/third-party-notices.mjs            write THIRD_PARTY_NOTICES.md
//   node scripts/third-party-notices.mjs --check    fail if the file is out of date
//
// Sources
//   Rust: `cargo metadata --locked` for the server (root workspace, package
//         offtray-server) on aarch64-apple-darwin and x86_64-unknown-linux-gnu,
//         and for the desktop app (apps/desktop/src-tauri, package
//         offtray-desktop) on aarch64-apple-darwin, via `cargo tree`
//         (feature-accurate per target). Dev dependencies, build-script
//         tooling (Tauri's build helpers) and procedural-macro crates with
//         what only they pull in are not shipped and not listed, except the
//         build dependencies named in BUNDLED_BUILD_DEPS, whose vendored C
//         sources are compiled into the binaries.
//   npm:  `pnpm licenses list --prod --json` for @offtray/web and
//         @offtray/desktop (the setup UI). Workspace packages are ours.
//   Texts: the LICENSE / COPYING / NOTICE files found at the top of each
//         dependency's source directory, grouped by identical content.
//
// Policy: every license expression must be satisfiable with the `allow` list
// of deny.toml, plus the per-crate `[[licenses.exceptions]]` entries. Anything
// else (including a missing license) fails the run with exit status 1, and
// nothing is written. Output is sorted and contains no local paths, so it is
// deterministic for a given Cargo.lock and pnpm-lock.yaml. It is formatted
// with the repository's Prettier so `pnpm format:check` accepts it.
//
// Requires: cargo (with the crates already downloaded; run a build or
// `cargo fetch --locked` first), corepack/pnpm and `pnpm install`.
import { execFileSync } from 'node:child_process';
import console from 'node:console';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const OUT = join(root, 'THIRD_PARTY_NOTICES.md');
const check = process.argv.includes('--check');
// Render the file even when the policy check fails (the violations are still
// printed and the exit status is still 1). For reviewing a proposed policy
// change only; CI and `make notices` never pass this.
const allowViolations = process.argv.includes('--allow-policy-violations');

// Build dependencies that vendor sources compiled into the shipped binaries.
const BUNDLED_BUILD_DEPS = new Set(['sqlcipher-src']);

const run = (cmd, args, opts = {}) =>
  execFileSync(cmd, args, {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: 256 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'pipe'],
    ...opts,
  });

// ------------------------------------------------------------------ policy
function parsePolicy() {
  const text = readFileSync(join(root, 'deny.toml'), 'utf8');
  const strings = (block) => [...block.matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  const lic = /\[licenses\][\s\S]*?\nallow\s*=\s*\[([\s\S]*?)\]/.exec(text);
  if (!lic) throw new Error('deny.toml: no [licenses] allow list found');
  const allow = new Set(strings(lic[1]));
  const exceptions = new Map(); // crate -> Set
  for (const m of text.matchAll(
    /\[\[licenses\.exceptions\]\]\s*\ncrate\s*=\s*"([^"]+)"\s*\nallow\s*=\s*\[([^\]]*)\]/g,
  )) {
    exceptions.set(m[1], new Set([...(exceptions.get(m[1]) ?? []), ...strings(m[2])]));
  }
  return { allow, exceptions };
}

/** Is an SPDX expression satisfied by the allowed identifiers? */
function satisfied(expr, allowed) {
  const tokens = expr
    .replace(/\//g, ' OR ') // legacy "MIT/Apache-2.0"
    .replace(/\(/g, ' ( ')
    .replace(/\)/g, ' ) ')
    .trim()
    .split(/\s+/);
  let i = 0;
  const parseOr = () => {
    let v = parseAnd();
    while (tokens[i] === 'OR') {
      i++;
      const r = parseAnd();
      v = v || r;
    }
    return v;
  };
  const parseAnd = () => {
    let v = parseAtom();
    while (tokens[i] === 'AND') {
      i++;
      const r = parseAtom();
      v = v && r;
    }
    return v;
  };
  const parseAtom = () => {
    const t = tokens[i++];
    if (t === '(') {
      const v = parseOr();
      if (tokens[i++] !== ')') throw new Error(`unbalanced parentheses in "${expr}"`);
      return v;
    }
    if (t === undefined || ['AND', 'OR', 'WITH', ')'].includes(t)) {
      throw new Error(`cannot parse license expression "${expr}"`);
    }
    let id = t;
    if (tokens[i] === 'WITH') {
      id = `${t} WITH ${tokens[i + 1]}`;
      i += 2;
    }
    return allowed.has(id);
  };
  const v = parseOr();
  if (i !== tokens.length) throw new Error(`cannot parse license expression "${expr}"`);
  return v;
}

const policy = parsePolicy();
const violations = [];
function enforce(kind, name, version, expr) {
  if (!expr || expr === 'UNKNOWN') {
    violations.push(`${kind} ${name}@${version}: no license expression`);
    return;
  }
  const allowed = new Set([...policy.allow, ...(policy.exceptions.get(name) ?? [])]);
  let ok;
  try {
    ok = satisfied(expr, allowed);
  } catch (e) {
    violations.push(`${kind} ${name}@${version}: ${e.message}`);
    return;
  }
  if (!ok)
    violations.push(`${kind} ${name}@${version}: "${expr}" is outside the policy in deny.toml`);
}

// ----------------------------------------------------------------- license text
const LICENSE_FILE = /^(LICEN[CS]E|COPYING|UNLICENSE|NOTICE)([-._].*)?$/i;
function licenseFiles(dir) {
  if (!dir || !existsSync(dir)) return [];
  return readdirSync(dir, { withFileTypes: true })
    .filter((e) => e.isFile() && LICENSE_FILE.test(e.name))
    .filter((e) => !/\.(rs|ts|js|json|toml)$/i.test(e.name))
    .map((e) => e.name)
    .sort();
}
const texts = new Map(); // sha -> { text, users:Set }
function collectTexts(dir, label) {
  for (const f of licenseFiles(dir)) {
    const text = readFileSync(join(dir, f), 'utf8').replace(/\r\n/g, '\n').trim();
    if (!text) continue;
    const sha = createHash('sha256').update(text).digest('hex');
    if (!texts.has(sha)) texts.set(sha, { text, users: new Set() });
    texts.get(sha).users.add(label);
  }
}

// -------------------------------------------------------------------- rust
// `cargo tree` resolves features per target, so it lists what is really
// compiled for the target, without build-script tooling (`-e normal` leaves
// build dependencies out) and without procedural-macro crates and the crates
// only they use (`no-proc-macro`).
function treeLines(manifestPath, pkg, triple) {
  const args = ['tree', '--locked', '--manifest-path', manifestPath, '-p', pkg];
  if (triple) args.push('--target', triple, '-e', 'normal,no-proc-macro');
  else args.push('--target', 'all', '-e', 'normal,build,no-proc-macro');
  args.push('--prefix', 'none', '--format', '{p}|{l}|{r}');
  return run('cargo', args).split('\n').filter(Boolean);
}

function rustDeps(manifestPath, rootPackage, triple) {
  // Source directories (for license files), by name@version.
  const meta = JSON.parse(
    run('cargo', [
      'metadata',
      '--format-version',
      '1',
      '--locked',
      '--manifest-path',
      manifestPath,
    ]),
  );
  const dirs = new Map(
    meta.packages.map((p) => [`${p.name}@${p.version}`, dirname(p.manifest_path)]),
  );
  const lines = treeLines(manifestPath, rootPackage, triple);
  // Build dependencies whose vendored sources are compiled into the binary.
  for (const name of BUNDLED_BUILD_DEPS) {
    if (meta.packages.some((p) => p.name === name))
      lines.push(...treeLines(manifestPath, name, null));
  }
  const out = new Map();
  for (const raw of lines) {
    const line = raw.replace(/ \((\*|proc-macro)\)/g, '');
    const [id, license, repository] = line.split('|');
    const m = /^(\S+) v(\S+)(?: \((.*)\))?$/.exec(id.trim());
    if (!m) throw new Error(`cannot parse cargo tree line: ${line}`);
    const [, name, version, source] = m;
    if (source?.startsWith('/')) continue; // workspace and path crates are Offtray's own
    const key = `${name}@${version}`;
    out.set(key, {
      name,
      version,
      license: license ? license.replace(/\//g, ' OR ') : null,
      repository: repository ?? '',
      dir: dirs.get(key),
    });
  }
  return [...out.values()];
}

const rust = new Map(); // name@version -> entry (+ shipped Set)
function addRust(list, product) {
  for (const c of list) {
    const key = `${c.name}@${c.version}`;
    if (!rust.has(key)) rust.set(key, { ...c, shipped: new Set() });
    rust.get(key).shipped.add(product);
  }
}
addRust(rustDeps('Cargo.toml', 'offtray-server', 'aarch64-apple-darwin'), 'server');
addRust(rustDeps('Cargo.toml', 'offtray-server', 'x86_64-unknown-linux-gnu'), 'server');
addRust(
  rustDeps('apps/desktop/src-tauri/Cargo.toml', 'offtray-desktop', 'aarch64-apple-darwin'),
  'desktop',
);
const rustList = [...rust.values()].sort(
  (a, b) =>
    a.name.localeCompare(b.name, 'en') ||
    a.version.localeCompare(b.version, 'en', { numeric: true }),
);
for (const c of rustList) {
  enforce('crate', c.name, c.version, c.license);
  collectTexts(c.dir, `${c.name} ${c.version}`);
}

// --------------------------------------------------------------------- npm
const npm = new Map();
function addNpm(filter, product) {
  const out = JSON.parse(
    run('corepack', ['pnpm', '--filter', filter, 'licenses', 'list', '--prod', '--json']),
  );
  for (const [, pkgs] of Object.entries(out)) {
    for (const p of pkgs) {
      if (p.name.startsWith('@offtray/')) continue;
      p.versions.forEach((version, i) => {
        const key = `${p.name}@${version}`;
        if (!npm.has(key)) {
          npm.set(key, {
            name: p.name,
            version,
            license: p.license,
            homepage: p.homepage ?? '',
            dir: p.paths[i] ?? p.paths[0],
            shipped: new Set(),
          });
        }
        npm.get(key).shipped.add(product);
      });
    }
  }
}
addNpm('@offtray/web', 'web UI');
addNpm('@offtray/desktop', 'desktop setup UI');
const npmList = [...npm.values()].sort(
  (a, b) =>
    a.name.localeCompare(b.name, 'en') ||
    a.version.localeCompare(b.version, 'en', { numeric: true }),
);
for (const p of npmList) {
  enforce('npm', p.name, p.version, p.license);
  collectTexts(p.dir, `${p.name} ${p.version}`);
}

let exitStatus = 0;
if (violations.length > 0) {
  console.error('third-party-notices: license policy violations (see deny.toml):');
  for (const v of violations.sort()) console.error(`  ${v}`);
  if (!allowViolations) process.exit(1);
  exitStatus = 1;
}

// ------------------------------------------------------------------ render
const cell = (s) =>
  String(s ?? '')
    .replace(/\\/g, '\\\\')
    .replace(/\|/g, '\\|')
    .replace(/\n/g, ' ');
const link = (u) => (u ? `<${u}>` : '');
const lines = [];
lines.push(
  '# Third-party notices',
  '',
  'Offtray is licensed under the Apache License 2.0 (see `LICENSE` and `NOTICE`).',
  'It ships with the third-party software listed below, under the licenses shown.',
  'This file is generated by `scripts/third-party-notices.mjs` (`make notices`);',
  'do not edit it by hand.',
  '',
  `${rustList.length} Rust crates and ${npmList.length} npm packages are listed.`,
  'Development-only tooling (compilers, test frameworks, bundlers) is not',
  'shipped and not listed. Every license is permitted by the policy in',
  '`deny.toml`; the few weak-copyleft (MPL-2.0) and public-domain exceptions are',
  'declared there with their reasons.',
  '',
  '## Rust crates',
  '',
  'Dependencies of `offtray-server` (macOS arm64 and Linux x86_64 builds) and of',
  'the desktop app (macOS arm64), including the build dependency that vendors',
  'the SQLCipher sources. "Shipped in" is `server`, `desktop` or both.',
  '',
  '| Crate | Version | License | Repository | Shipped in |',
  '| --- | --- | --- | --- | --- |',
);
for (const c of rustList) {
  lines.push(
    `| ${cell(c.name)} | ${cell(c.version)} | ${cell(c.license)} | ${link(c.repository)} | ${[...c.shipped].sort().join(', ')} |`,
  );
}
lines.push(
  '',
  '## npm packages (production)',
  '',
  'Production dependencies of the web UI (embedded in `offtray-server`) and of the',
  'desktop setup UI.',
  '',
  '| Package | Version | License | Homepage | Shipped in |',
  '| --- | --- | --- | --- | --- |',
);
for (const p of npmList) {
  lines.push(
    `| ${cell(p.name)} | ${cell(p.version)} | ${cell(p.license)} | ${link(p.homepage)} | ${[...p.shipped].sort().join(', ')} |`,
  );
}
lines.push(
  '',
  '## Bundled components that are not crates or npm packages',
  '',
  '- **SQLCipher** (BSD-3-Clause, Copyright Zetetic LLC) and **SQLite** (public',
  '  domain), compiled from the amalgamation shipped in the `sqlcipher-src` crate',
  '  and linked into `offtray-server` through `rusqlite` with the',
  '  `bundled-sqlcipher` feature. SQLCipher uses the platform crypto library',
  '  (CommonCrypto on macOS, libcrypto on Linux).',
  '- **AWS-LC**, the cryptographic library behind Rustls and the encryption',
  '  helpers, compiled from the C sources shipped in the `aws-lc-sys` crate',
  '  (Apache-2.0 OR ISC, with portions under the OpenSSL license, BSD-3-Clause',
  '  and MIT). Its notices are in the crate sources listed above.',
  '- **IANA Time Zone Database** (public domain), compiled into the `jiff-tzdb`',
  '  crate and used for time-zone rules.',
  '- **Lucide icons** (ISC, with portions derived from Feather under MIT),',
  '  bundled through the `lucide-react` npm package in the web UI and the',
  '  desktop setup UI.',
  '',
  '## License texts',
  '',
  'The license and notice files found in the source of each dependency, grouped',
  'by identical content. The crates and packages each text applies to are listed',
  'above it.',
);
const textList = [...texts.entries()]
  .map(([sha, v]) => ({ sha, text: v.text, users: [...v.users].sort() }))
  .sort((a, b) => a.users[0].localeCompare(b.users[0], 'en') || a.sha.localeCompare(b.sha));
for (const t of textList) {
  const fence = '`'.repeat(Math.max(3, ...[...t.text.matchAll(/`+/g)].map((m) => m[0].length + 1)));
  lines.push(
    '',
    `### ${t.users.length === 1 ? t.users[0] : `${t.users[0]} and ${t.users.length - 1} more`}`,
    '',
  );
  if (t.users.length > 1) lines.push(`Applies to: ${t.users.join(', ')}`, '');
  lines.push(fence + 'text', t.text, fence);
}
let output = lines.join('\n') + '\n';

// Format with the repository's Prettier so `format:check` accepts the file.
const prettier = join(root, 'node_modules/.bin/prettier');
if (!existsSync(prettier)) {
  console.error(
    'third-party-notices: run `pnpm install` first (Prettier is needed to format the output)',
  );
  process.exit(2);
}
output = execFileSync(prettier, ['--stdin-filepath', 'THIRD_PARTY_NOTICES.md'], {
  cwd: root,
  input: output,
  encoding: 'utf8',
  maxBuffer: 256 * 1024 * 1024,
});

if (check) {
  const current = existsSync(OUT) ? readFileSync(OUT, 'utf8') : '';
  if (current !== output) {
    console.error('third-party-notices: THIRD_PARTY_NOTICES.md is out of date; run `make notices`');
    process.exit(1);
  }
  console.log(
    `third-party-notices: up to date (${rustList.length} crates, ${npmList.length} npm packages)`,
  );
} else {
  writeFileSync(OUT, output);
  console.log(
    `third-party-notices: wrote THIRD_PARTY_NOTICES.md (${rustList.length} crates, ${npmList.length} npm packages, ${textList.length} license texts, ${(output.length / 1024).toFixed(0)} KiB)`,
  );
}
process.exitCode = exitStatus;
