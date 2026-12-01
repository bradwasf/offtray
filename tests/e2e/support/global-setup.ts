/**
 * Builds what the suite runs, once per invocation:
 *
 * 1. the production web UI (`@offtray/web build` -> `apps/web/dist`), which
 *    the server's build script embeds;
 * 2. `offtray-server` (debug by default, `OFFTRAY_E2E_PROFILE=release` for a
 *    release build) into `$CARGO_TARGET_DIR` (default `target/e2e`).
 *
 * `OFFTRAY_E2E_SERVER=/path/to/offtray-server` runs an existing binary and
 * builds nothing; `OFFTRAY_E2E_SKIP_BUILD=1` reuses the last build.
 */
import { execFileSync } from 'node:child_process';
import { REPO_ROOT, serverBinary, targetDir } from './paths';

export default function globalSetup(): void {
  if (process.env.OFFTRAY_E2E_SERVER || process.env.OFFTRAY_E2E_SKIP_BUILD === '1') {
    serverBinary();
    return;
  }
  const opts = { cwd: REPO_ROOT, stdio: 'inherit' as const };
  execFileSync('corepack', ['pnpm', '--filter', '@offtray/web', 'build'], opts);
  const args = ['build', '-p', 'offtray-server', '--locked'];
  if (process.env.OFFTRAY_E2E_PROFILE === 'release') args.push('--release');
  execFileSync('cargo', args, {
    ...opts,
    env: { ...process.env, CARGO_TARGET_DIR: targetDir() },
  });
  serverBinary();
}
