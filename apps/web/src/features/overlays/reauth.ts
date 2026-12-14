import { call, isApiError, setCsrfToken } from '../../api/client';
import { clearSessionCaches } from '../../pwa/caches';
import { confirmAction } from './Confirm';

/**
 * Sensitive changes (recovery codes, passkeys, pairing codes, host
 * configuration, removing or re-authorising accounts, pointing local AI at another address or
 * turning it on, testing or adding a mail server on the private network) need a recent
 * sign-in on this device;
 * the server answers `403 forbidden` otherwise. Offers the way through:
 * sign out now and sign in again. Returns true when `e` was that refusal.
 */
export function offerReauth(e: unknown): boolean {
  if (!isApiError(e, 'forbidden')) return false;
  void confirmAction({
    title: 'Sign in again to continue',
    body: 'For your security, this change needs a recent sign-in on this device. Sign out now, sign in again (with a passkey, a recovery code, or a pairing code from a signed-in device or from the server console), then try again.',
    confirmLabel: 'Sign out and sign in again',
    tone: 'primary',
  }).then(async (ok) => {
    if (!ok) return;
    await call('logout').catch(() => undefined);
    setCsrfToken(null);
    await clearSessionCaches();
    window.location.reload();
  });
  return true;
}
