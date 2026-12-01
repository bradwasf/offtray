/* global process, URL, console, setTimeout */
/* eslint-disable no-console -- a command-line capture script */
// Captures the documentation screenshots from the real offtray-server with
// synthetic demo data. Not part of any test suite.
//
//   make server                                   # or any offtray-server build with the UI embedded
//   node docs/assets/screenshots/capture.mjs      # from the repository root
//
// Environment (all optional):
//   OFFTRAY_SHOT_SERVER  path to offtray-server (default target/release-dist/release/offtray-server)
//   OFFTRAY_SHOT_SCALE   device scale factor (default 1.5, keeps each PNG under about 600 KB)
//   OFFTRAY_SHOT_ONLY    comma-separated shot names to (re)capture, e.g. "inbox,palette"
//
// What it does, per theme (dark, light), mirroring tests/e2e/support/server.ts:
// a fresh temporary data directory, `init --key-files --demo` (never the
// Keychain), `run` on a free loopback port, the owner setup code read from
// <data>/setup-code.txt (stderr is a pipe, so the server never prints it),
// then the UI in WebKit at 1440x900. Every request to another origin is
// aborted, so nothing leaves the machine and remote images stay blocked. The
// server is stopped and the directory deleted at the end, also on failure.
// Uses @playwright/test from tests/e2e (install with `make setup`).
import { execFile, spawn } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '../../..');
const require = createRequire(join(repo, 'tests/e2e/package.json'));
const { webkit } = require('@playwright/test');

const server =
  process.env.OFFTRAY_SHOT_SERVER ?? join(repo, 'target/release-dist/release/offtray-server');
const scale = Number(process.env.OFFTRAY_SHOT_SCALE ?? '1.5');
const only = process.env.OFFTRAY_SHOT_ONLY?.split(',').map((s) => s.trim());
const run = promisify(execFile);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const env = () => ({ PATH: process.env.PATH ?? '/usr/bin:/bin', HOME: tmpdir(), TMPDIR: tmpdir() });

async function startServer() {
  const root = await mkdtemp(join(tmpdir(), 'offtray-shots-'));
  const data = join(root, 'data');
  await run(server, ['init', '--data-dir', data, '--key-files', '--demo'], { env: env() });
  const proc = spawn(server, ['run', '--data-dir', data, '--listen', '127.0.0.1:0'], {
    env: env(),
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let out = '';
  proc.stdout.on('data', (b) => (out += b));
  proc.stderr.on('data', (b) => (out += b));
  const stop = async () => {
    if (proc.exitCode === null) {
      const done = new Promise((r) => proc.once('exit', r));
      proc.kill('SIGTERM');
      await done;
    }
    await rm(root, { recursive: true, force: true });
  };
  try {
    let port = 0;
    for (let i = 0; i < 1200 && !port; i++) {
      const m = /is running at http:\/\/127\.0\.0\.1:(\d+)/.exec(out);
      if (m) port = Number(m[1]);
      else await sleep(25);
    }
    if (!port) throw new Error('offtray-server did not start');
    let code = null;
    for (let i = 0; i < 400 && !code; i++) {
      const text = await readFile(join(data, 'setup-code.txt'), 'utf8').catch(() => '');
      code = /Owner setup code: ([0-9A-Z-]+)/.exec(text)?.[1] ?? null;
      if (!code) await sleep(25);
    }
    if (!code) throw new Error('no setup code file');
    return { origin: `http://127.0.0.1:${port}`, code, stop };
  } catch (e) {
    await stop();
    throw e;
  }
}

async function newContext(browser, origin, theme) {
  const ctx = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: scale,
    colorScheme: theme,
    reducedMotion: 'reduce',
  });
  const allowed = new URL(origin).origin;
  await ctx.route('**/*', (route) => {
    let o = '';
    try {
      o = new URL(route.request().url()).origin;
    } catch {
      /* unparsable: abort */
    }
    return o === allowed ? route.continue() : route.abort('blockedbyclient');
  });
  return ctx;
}

async function shot(page, name, theme) {
  if (only && !only.includes(name)) return;
  await page.waitForTimeout(400);
  const file = join(here, `${name}-${theme}.png`);
  await page.screenshot({ path: file });
  console.log(`wrote ${file}`);
}

const list = (page) => page.getByRole('listbox', { name: /conversations/i });

async function openConversation(page, subject) {
  const row = list(page).getByRole('option', { name: subject }).first();
  for (let i = 0; i < 60 && (await row.count()) === 0; i++) {
    await list(page).evaluate((el) => {
      let s = el;
      while (s && s.scrollHeight <= s.clientHeight + 1) s = s.parentElement;
      if (s) s.scrollTop += s.clientHeight * 0.8;
    });
    await page.waitForTimeout(60);
  }
  await row.click();
  await page.locator('article.reader h2#reader-subject').waitFor();
  // Back to the top of the list, so the picture starts with the newest mail.
  await list(page).evaluate((el) => {
    let s = el;
    while (s && s.scrollHeight <= s.clientHeight + 1) s = s.parentElement;
    if (s) s.scrollTop = 0;
  });
  await page.mouse.move(1430, 890);
  await page.waitForTimeout(600);
}

async function openSettings(page, section) {
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Settings' });
  await dialog.waitFor();
  await dialog
    .getByRole('navigation', { name: 'Settings sections' })
    .getByRole('button', { name: section })
    .click();
  return dialog;
}

async function captureTheme(browser, theme) {
  const srv = await startServer();
  try {
    const ctx = await newContext(browser, srv.origin, theme);
    const page = await ctx.newPage();

    // First run: claim, recovery codes, remote access.
    await page.goto(srv.origin);
    await page.getByRole('heading', { name: 'Claim this server' }).waitFor();
    await shot(page, 'setup-claim', theme);
    await page.getByLabel('Setup code').fill(srv.code);
    await page.getByRole('button', { name: 'Claim server' }).click();
    await page.getByRole('heading', { name: 'Secure your access' }).waitFor();
    await page.getByRole('button', { name: 'Show my recovery codes' }).click();
    await page.getByRole('checkbox').check();
    await page.getByRole('button', { name: 'Continue' }).click();
    await page.getByRole('heading', { name: 'Reach it from your other devices' }).waitFor();
    await shot(page, 'setup-remote-access', theme);
    await page.getByRole('button', { name: 'Skip for now' }).click();
    await page.getByRole('heading', { name: 'Add your mail' }).waitFor();
    await page.getByRole('button', { name: 'Continue' }).click();
    await page.getByRole('button', { name: 'Open inbox' }).click();
    await list(page).getByRole('option').first().waitFor();
    await page.waitForTimeout(2000); // let the demo sync and prefetch settle

    // Inbox with a readable thread open.
    await openConversation(page, /Thursday Readers: what next\?/);
    await shot(page, 'inbox', theme);

    // The newsletter, remote images blocked.
    await openConversation(page, /Winter notes: wool, lamps and long evenings/);
    await shot(page, 'newsletter-images-blocked', theme);

    // Command palette.
    await page.keyboard.press('Meta+k');
    await page.getByRole('dialog').first().waitFor();
    await shot(page, 'command-palette', theme);
    await page.keyboard.press('Escape');

    // Composer.
    await page
      .getByRole('navigation', { name: 'Mailboxes' })
      .getByRole('button', { name: /^New message/ })
      .click();
    const composer = page
      .locator('[role="dialog"].composer, [role="dialog"]:has(.composer__head)')
      .first();
    await composer.waitFor();
    await composer.getByRole('combobox', { name: 'To' }).fill('ines@example.org');
    await composer.getByRole('combobox', { name: 'To' }).press('Enter');
    await composer.getByLabel('Subject').fill('Lamps for the reading corner');
    await composer
      .getByRole('textbox', { name: 'Message' })
      .fill('Hi,\n\nThe brass one from the newsletter looks right. Shall we order two?\n\nNora');
    await page.mouse.move(1430, 890);
    await shot(page, 'composer', theme);
    await page.keyboard.press('Escape');
    await page.waitForTimeout(500);

    // Settings.
    await page.goto(srv.origin);
    await list(page).getByRole('option').first().waitFor();
    await openSettings(page, 'Devices & security');
    await shot(page, 'settings-devices', theme);
    await openSettings(page, 'Hosting').catch(async () => {
      const dialog = page.getByRole('dialog', { name: 'Settings' });
      await dialog
        .getByRole('navigation', { name: 'Settings sections' })
        .getByRole('button', { name: 'Hosting' })
        .click();
    });
    await shot(page, 'settings-hosting', theme);

    // Sign-in, from a second browser without a session.
    const other = await newContext(browser, srv.origin, theme);
    const p2 = await other.newPage();
    await p2.goto(srv.origin);
    await p2.getByRole('heading', { name: /sign in/i }).waitFor();
    await shot(p2, 'sign-in', theme);
    await other.close();
    await ctx.close();
  } finally {
    await srv.stop();
  }
}

const browser = await webkit.launch();
try {
  for (const theme of ['dark', 'light']) await captureTheme(browser, theme);
} finally {
  await browser.close();
}
