import type { PushPreferences, PushState } from '@offtray/contracts';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { call } from '../../api/client';

export const pushKey = ['push'] as const;

/** `GET /push`: key, preferences and subscribed devices. */
export const usePushState = () =>
  useQuery({ queryKey: pushKey, queryFn: () => call('getPushState'), retry: false });

/** Patches the push preferences, optimistically. */
export function useUpdatePushPreferences() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (patch: Partial<PushPreferences>) => call('updatePushPreferences', { body: patch }),
    onMutate: async (patch) => {
      await qc.cancelQueries({ queryKey: pushKey });
      const before = qc.getQueryData<PushState>(pushKey);
      if (before) {
        qc.setQueryData<PushState>(pushKey, {
          ...before,
          preferences: { ...before.preferences, ...patch },
        });
      }
      return { before };
    },
    onError: (_e, _patch, ctx) => {
      if (ctx?.before) qc.setQueryData(pushKey, ctx.before);
    },
    onSuccess: (preferences) => {
      const now = qc.getQueryData<PushState>(pushKey);
      if (now) qc.setQueryData<PushState>(pushKey, { ...now, preferences });
    },
  });
}
