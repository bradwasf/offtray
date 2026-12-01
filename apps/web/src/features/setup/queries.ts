import { useQuery } from '@tanstack/react-query';
import { call } from '../../api/client';
import { qk } from '../../api/queries';
import { type PasskeySupport, passkeySupport } from '../../lib/webauthn';

export const usePasskeys = (enabled = true) =>
  useQuery({
    queryKey: qk.passkeys,
    enabled,
    queryFn: async () => (await call('listPasskeys')).items,
  });

export const useRecoveryStatus = (enabled = true) =>
  useQuery({ queryKey: qk.recovery, enabled, queryFn: () => call('getRecoveryStatus') });

export const useHostConfig = (enabled = true) =>
  useQuery({ queryKey: qk.host, enabled, queryFn: () => call('getHostConfig') });

export const useDevices = () =>
  useQuery({ queryKey: qk.devices, queryFn: async () => (await call('listDevices')).items });

/** The public server meta (sign-in methods and what this origin supports). */
export const useServerMeta = (enabled = true) =>
  useQuery({ queryKey: qk.meta, enabled, queryFn: () => call('getMeta'), staleTime: 60_000 });

/**
 * Whether this page can create passkeys: the browser's own support and the
 * address it was opened at, and then the server's verdict for this origin
 * (only a registered HTTPS origin with a relying-party ID can use passkeys).
 */
export function usePasskeySupport(): PasskeySupport & { pending: boolean } {
  const local = passkeySupport();
  const meta = useServerMeta(local.available);
  if (!local.available) return { ...local, pending: false };
  if (meta.isPending) return { available: false, reason: null, pending: true };
  if (meta.data && !meta.data.auth.passkeysAvailable)
    return { available: false, reason: 'origin', pending: false };
  return { ...local, pending: false };
}
