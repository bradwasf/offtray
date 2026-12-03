import { describe, expect, it } from 'vitest';
import { keyboardInset } from '../src/lib/viewport';
import { type WorkerEnv, workerWanted } from '../src/pwa/register';
import { updateAvailable } from '../src/pwa/updates';

describe('on-screen keyboard', () => {
  it('is the part of the layout viewport the visual viewport lost', () => {
    expect(keyboardInset(844, { height: 508, offsetTop: 0, scale: 1 })).toBe(336);
    // Safari pans the visual viewport to keep the caret visible.
    expect(keyboardInset(844, { height: 508, offsetTop: 40, scale: 1 })).toBe(296);
  });

  it('is zero without a keyboard, for toolbars, when zoomed, or without visualViewport', () => {
    expect(keyboardInset(844, { height: 844, offsetTop: 0, scale: 1 })).toBe(0);
    expect(keyboardInset(844, { height: 790, offsetTop: 0, scale: 1 })).toBe(0);
    expect(keyboardInset(844, { height: 300, offsetTop: 100, scale: 2 })).toBe(0);
    expect(keyboardInset(844, null)).toBe(0);
  });
});

describe('updates', () => {
  it('offers a reload for a waiting worker or a different server version', () => {
    expect(updateAvailable({ workerReady: false, serverVersion: null }, '0.1.0')).toBe(false);
    expect(updateAvailable({ workerReady: false, serverVersion: '0.1.0' }, '0.1.0')).toBe(false);
    expect(updateAvailable({ workerReady: false, serverVersion: '0.2.0' }, '0.1.0')).toBe(true);
    expect(updateAvailable({ workerReady: true, serverVersion: '0.1.0' }, '0.1.0')).toBe(true);
  });
});

describe('service worker registration', () => {
  const base: WorkerEnv = {
    supported: true,
    secure: true,
    inShell: false,
    production: true,
    fakeApi: false,
    fakeOptIn: false,
  };
  it('registers in a secure production browser only', () => {
    expect(workerWanted(base)).toBe(true);
    expect(workerWanted({ ...base, secure: false })).toBe(false);
    expect(workerWanted({ ...base, supported: false })).toBe(false);
    expect(workerWanted({ ...base, production: false })).toBe(false);
  });
  it('never inside the desktop app', () => {
    expect(workerWanted({ ...base, inShell: true })).toBe(false);
  });
  it('in the fake-API test build only when a test asks', () => {
    expect(workerWanted({ ...base, fakeApi: true })).toBe(false);
    expect(workerWanted({ ...base, fakeApi: true, fakeOptIn: true })).toBe(true);
  });
});
