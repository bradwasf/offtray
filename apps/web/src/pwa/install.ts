import { createStore, useStore } from '../lib/store';

/**
 * Installation state of the web app, by feature detection only (never the
 * user agent): whether this window runs as an installed app, whether the
 * origin allows installing at all, and Chromium's install prompt when the
 * browser offers one.
 */

interface InstallPromptEvent extends Event {
  prompt: () => Promise<void>;
  userChoice: Promise<{ outcome: 'accepted' | 'dismissed' }>;
}

export interface InstallState {
  standalone: boolean;
  /** A browser install prompt is available (Chromium on a secure origin). */
  promptable: boolean;
  /** Installed during this visit. */
  installed: boolean;
}

let deferred: InstallPromptEvent | null = null;

export function isStandalone(): boolean {
  if (typeof window === 'undefined') return false;
  const nav = navigator as Navigator & { standalone?: boolean };
  return (
    nav.standalone === true ||
    window.matchMedia?.('(display-mode: standalone)').matches === true ||
    window.matchMedia?.('(display-mode: fullscreen)').matches === true
  );
}

export const installStore = createStore<InstallState>({
  standalone: isStandalone(),
  promptable: false,
  installed: false,
});
export const useInstall = () => useStore(installStore, (s) => s);

export function watchInstallState(): void {
  window.addEventListener('beforeinstallprompt', (e) => {
    e.preventDefault();
    deferred = e as InstallPromptEvent;
    installStore.set((s) => ({ ...s, promptable: true }));
  });
  window.addEventListener('appinstalled', () => {
    deferred = null;
    installStore.set((s) => ({ ...s, promptable: false, installed: true }));
  });
  window.matchMedia?.('(display-mode: standalone)').addEventListener?.('change', () => {
    installStore.set((s) => ({ ...s, standalone: isStandalone() }));
  });
}

/** Shows the browser's own install dialog, where there is one. */
export async function promptInstall(): Promise<boolean> {
  const e = deferred;
  if (!e) return false;
  deferred = null;
  installStore.set((s) => ({ ...s, promptable: false }));
  await e.prompt();
  const choice = await e.userChoice;
  return choice.outcome === 'accepted';
}
