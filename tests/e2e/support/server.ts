/**
 * Starts and stops the real `offtray-server` binary for one test: a fresh
 * temporary data directory with key files (never the Keychain), `init
 * --key-files --demo`, `run` on a free loopback port, the owner setup code
 * captured from the console. Every process started here is killed when the
 * test ends (and when the runner exits), and the directory is removed.
 */
import { type ChildProcess, execFile, spawn } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { serverBinary } from './paths';

const run = promisify(execFile);

const live = new Set<ChildProcess>();
process.on('exit', () => {
  for (const p of live) p.kill('SIGKILL');
});

export interface LaunchOptions {
  /** Create the two demo accounts (default true). */
  demo?: boolean;
  /** `--demo-fixture FILE`: test-only extra mail delivered into the personal demo account. */
  demoFixture?: string;
}

export class ServerProcess {
  private proc: ChildProcess | null = null;
  private output = '';
  port = 0;
  /** The owner setup code printed at the last start, if any. */
  setupCode: string | null = null;

  private constructor(
    readonly root: string,
    readonly dataDir: string,
    private readonly opts: LaunchOptions,
  ) {}

  static async launch(opts: LaunchOptions = {}): Promise<ServerProcess> {
    const root = await mkdtemp(join(tmpdir(), 'offtray-e2e-'));
    const dataDir = join(root, 'data');
    const args = ['init', '--data-dir', dataDir, '--key-files'];
    if (opts.demo ?? true) args.push('--demo');
    await run(serverBinary(), args, { env: minimalEnv() });
    const server = new ServerProcess(root, dataDir, opts);
    await server.start();
    return server;
  }

  get origin(): string {
    return `http://127.0.0.1:${this.port}`;
  }

  /** Everything the server printed since its last start (logs never carry secrets, the setup code aside). */
  get log(): string {
    return this.output;
  }

  get running(): boolean {
    return this.proc !== null && this.proc.exitCode === null && this.proc.signalCode === null;
  }

  /** Starts `run`; on a restart the same port is reused so the origin stays the same. */
  async start(): Promise<void> {
    if (this.running) throw new Error('already running');
    const args = ['run', '--data-dir', this.dataDir, '--listen', `127.0.0.1:${this.port}`];
    if (this.opts.demoFixture) args.push('--demo-fixture', this.opts.demoFixture);
    if (process.env.OFFTRAY_E2E_LOG) args.push('--log', process.env.OFFTRAY_E2E_LOG);
    this.output = '';
    this.setupCode = null;
    const proc = spawn(serverBinary(), args, {
      env: minimalEnv(),
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    this.proc = proc;
    live.add(proc);
    proc.on('exit', () => live.delete(proc));
    const onData = (b: Buffer) => {
      this.output += b.toString('utf8');
    };
    proc.stdout?.on('data', onData);
    proc.stderr?.on('data', onData);

    const started = Date.now();
    for (;;) {
      const m = /is running at http:\/\/127\.0\.0\.1:(\d+)/.exec(this.output);
      if (m?.[1]) {
        this.port = Number(m[1]);
        break;
      }
      if (!this.running) throw new Error(`offtray-server exited during start:\n${this.output}`);
      if (Date.now() - started > 30_000)
        throw new Error(`offtray-server did not start:\n${this.output}`);
      await sleep(25);
    }
    // While nobody owns the server it mints a setup code. Our stderr is a
    // pipe, not a terminal, so the code is never printed (it could end up in
    // a service log): it is in `<data>/setup-code.txt` (0600).
    if ((await this.meta()).setup !== 'needs_owner') return;
    const deadline = Date.now() + 10_000;
    for (;;) {
      const code = await this.codeFile('Owner setup code');
      if (code) {
        if (this.output.includes(code))
          throw new Error('the setup code reached the console output');
        this.setupCode = code;
        return;
      }
      if (Date.now() > deadline) throw new Error(`no setup code file:\n${this.output}`);
      await sleep(25);
    }
  }

  /** The code in `<data>/setup-code.txt`, if that file exists. */
  async codeFile(label: string): Promise<string | null> {
    try {
      const text = await readFile(join(this.dataDir, 'setup-code.txt'), 'utf8');
      const m = new RegExp(`${label}: ([0-9A-Z-]+)`).exec(text);
      return m?.[1] ?? null;
    } catch {
      return null;
    }
  }

  /** `GET /api/v1/meta` (public). */
  async meta(): Promise<{ setup: string; mode: string; auth: Record<string, boolean> }> {
    const res = await fetch(`${this.origin}/api/v1/meta`);
    return (await res.json()) as { setup: string; mode: string; auth: Record<string, boolean> };
  }

  /** Graceful stop (SIGTERM by default); resolves with the exit code. */
  async stop(signal: NodeJS.Signals = 'SIGTERM'): Promise<number | null> {
    const proc = this.proc;
    if (!proc || !this.running) return proc?.exitCode ?? null;
    const exited = new Promise<number | null>((resolve) =>
      proc.once('exit', (code) => resolve(code)),
    );
    proc.kill(signal);
    const timer = setTimeout(() => proc.kill('SIGKILL'), 15_000);
    const code = await exited;
    clearTimeout(timer);
    return code;
  }

  /**
   * `offtray-server setup-code` on the same data directory: a pairing code
   * once owned. Not a terminal here, so it goes to `setup-code.txt` too.
   */
  async consoleCode(): Promise<string> {
    const { stdout, stderr } = await run(
      serverBinary(),
      ['setup-code', '--data-dir', this.dataDir],
      { env: minimalEnv() },
    );
    const code = (await this.codeFile('Pairing code')) ?? (await this.codeFile('Owner setup code'));
    if (!code) throw new Error(`setup-code wrote no code:\n${stdout}\n${stderr}`);
    if (`${stdout}${stderr}`.includes(code)) throw new Error('the code reached the console output');
    return code;
  }

  async dispose(): Promise<void> {
    await this.stop().catch(() => undefined);
    await rm(this.root, { recursive: true, force: true });
  }
}

/** Only what the server needs; never anything secret. */
function minimalEnv(): NodeJS.ProcessEnv {
  return {
    PATH: process.env.PATH ?? '/usr/bin:/bin',
    HOME: process.env.HOME ?? tmpdir(),
    TMPDIR: tmpdir(),
  };
}

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
