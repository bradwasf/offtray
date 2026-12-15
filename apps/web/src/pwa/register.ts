import { isMacShell } from '../lib/shell';
import { noteWorkerReady } from './updates';

/**
 * Registers the service worker (`/sw.js`, scope `/`) and follows its updates.
 *
 * Not registered inside the desktop app (it has its own window and server),
 * on insecure origins (browsers refuse anyway), in development, or in the
 * fake-API test build unless a test asks for it with `?fake.sw=1`.
 */

export interface WorkerEnv {
  supported: boolean;
  secure: boolean;
  inShell: boolean;
  production: boolean;
  fakeApi: boolean;
  /** `fake.sw=1` in the URL (fake-API builds only). */
  fakeOptIn: boolean;
}

export function workerWanted(env: WorkerEnv): boolean {
  if (!env.supported || !env.secure || env.inShell || !env.production) return false;
  return !env.fakeApi || env.fakeOptIn;
}

/** How long to wait for a freshly found worker to install before reloading anyway. */
const INSTALL_WAIT_MS = 10_000;
/** A foreground return checks for a new worker at most this often. */
const RECHECK_MS = 15 * 60_000;

let registration: ServiceWorkerRegistration | null = null;
let reloading = false;

function env(): WorkerEnv {
  return {
    supported: typeof navigator !== 'undefined' && 'serviceWorker' in navigator,
    secure: typeof window !== 'undefined' && window.isSecureContext,
    inShell: isMacShell(),
    production: import.meta.env.PROD,
    fakeApi: import.meta.env.VITE_FAKE_API === '1',
    fakeOptIn:
      typeof location !== 'undefined' &&
      new URLSearchParams(location.search).get('fake.sw') === '1',
  };
}

function follow(reg: ServiceWorkerRegistration): void {
  registration = reg;
  const container = navigator.serviceWorker;
  // During first install WebKit can expose the same worker as both waiting
  // and controlling the page. Only a distinct worker is an update.
  const check = () => {
    if (reg.waiting && container.controller && reg.waiting !== container.controller)
      noteWorkerReady();
  };
  check();
  reg.addEventListener('updatefound', () => {
    const w = reg.installing;
    w?.addEventListener('statechange', () => {
      if (w.state === 'installed') check();
    });
  });
  // Another tab let the new worker take over: this page still runs the old
  // build, so offer the reload here too.
  let controller = container.controller;
  container.addEventListener('controllerchange', () => {
    const next = container.controller;
    if (!reloading && controller && next && next !== controller) noteWorkerReady();
    controller = next;
  });
  let lastCheck = Date.now();
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState !== 'visible' || Date.now() - lastCheck < RECHECK_MS) return;
    lastCheck = Date.now();
    void reg.update().catch(() => undefined);
  });
}

export function registerServiceWorker(): void {
  if (!workerWanted(env())) return;
  const start = () => {
    navigator.serviceWorker
      .register('/sw.js', { scope: '/', updateViaCache: 'none' })
      .then(follow)
      .catch(() => {
        // No worker: the app works as before, just without the offline shell.
      });
  };
  if (document.readyState === 'complete') start();
  else window.addEventListener('load', start, { once: true });
}

function installed(reg: ServiceWorkerRegistration): Promise<ServiceWorker | null> {
  if (reg.waiting) return Promise.resolve(reg.waiting);
  const w = reg.installing;
  if (!w) return Promise.resolve(null);
  return new Promise((resolve) => {
    const t = setTimeout(() => resolve(null), INSTALL_WAIT_MS);
    w.addEventListener('statechange', () => {
      if (w.state === 'installed' || w.state === 'redundant') {
        clearTimeout(t);
        resolve(reg.waiting);
      }
    });
  });
}

/**
 * "Reload": lets a waiting worker take over (fetching it first when only the
 * server's version said there is one), then reloads. Without a worker it is
 * a plain reload.
 */
export async function applyUpdate(): Promise<void> {
  const reg = registration;
  reloading = true;
  if (reg) {
    if (!reg.waiting) await reg.update().catch(() => undefined);
    const next = await installed(reg);
    if (next) {
      navigator.serviceWorker.addEventListener('controllerchange', () => location.reload(), {
        once: true,
      });
      next.postMessage({ type: 'skip-waiting' });
      // If the takeover doesn't happen, reload anyway: the shell comes from the network first.
      setTimeout(() => location.reload(), 3000);
      return;
    }
  }
  location.reload();
}
