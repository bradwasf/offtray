import { PRODUCT_VERSION } from '../app/identity';
import { createStore, useStore } from '../lib/store';

/**
 * Whether this window runs an older (or otherwise different) build of the app
 * than the server it talks to. Two signals:
 *
 * - a new service worker installed a new shell and is waiting to take over;
 * - the server reports a different version (`getMeta` at start, the event
 *   stream's `hello` on every reconnect, e.g. after the server was updated).
 *
 * Either one shows "Update available · Reload". Nothing reloads by itself, so
 * an open message is never lost to an update.
 */
export interface UpdateState {
  /** A new worker (and shell) is ready, or another tab already switched to it. */
  workerReady: boolean;
  /** The version the server last reported. */
  serverVersion: string | null;
}

export const updateStore = createStore<UpdateState>({ workerReady: false, serverVersion: null });

export function noteServerVersion(version: string): void {
  updateStore.set((s) => (s.serverVersion === version ? s : { ...s, serverVersion: version }));
}

export function noteWorkerReady(): void {
  updateStore.set((s) => (s.workerReady ? s : { ...s, workerReady: true }));
}

/** Pure: whether to offer a reload. */
export function updateAvailable(s: UpdateState, clientVersion: string): boolean {
  return s.workerReady || (s.serverVersion !== null && s.serverVersion !== clientVersion);
}

export const useUpdateAvailable = () =>
  useStore(updateStore, (s) => updateAvailable(s, PRODUCT_VERSION));
