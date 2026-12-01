import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const E2E_DIR = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const REPO_ROOT = resolve(E2E_DIR, '../..');
export const FIXTURES_DIR = join(REPO_ROOT, 'fixtures');

/** Where `global-setup.ts` builds the server unless `CARGO_TARGET_DIR` says otherwise. */
export const targetDir = (): string =>
  process.env.CARGO_TARGET_DIR ?? join(REPO_ROOT, 'target', 'e2e');

/**
 * The binary under test: `OFFTRAY_E2E_SERVER` (an existing build, nothing is
 * built) or the one `global-setup.ts` built.
 */
export function serverBinary(): string {
  const given = process.env.OFFTRAY_E2E_SERVER;
  if (given) return resolve(given);
  const profile = process.env.OFFTRAY_E2E_PROFILE === 'release' ? 'release' : 'debug';
  const built = join(targetDir(), profile, 'offtray-server');
  if (!existsSync(built)) throw new Error(`offtray-server not built at ${built}`);
  return built;
}
