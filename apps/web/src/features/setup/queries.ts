import { useQuery } from '@tanstack/react-query';
import { call } from '../../api/client';
import { qk } from '../../api/queries';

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
