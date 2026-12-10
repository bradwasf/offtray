/**
 * Client side of the optional local AI (`/ai/...`). The server talks to the
 * owner's model on loopback; this module only asks the server. Results are
 * kept in component state while shown and never stored.
 */
import {
  type AiSettings,
  type AiTask,
  type AiTaskResult,
  type ConversationId,
  DEFAULT_AI_SETTINGS,
  type OperationId,
} from '@offtray/contracts';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useCallback, useEffect, useRef, useState } from 'react';
import { call, errorMessage, isApiError } from '../../api/client';
import { newOperationId } from '../../lib/ids';

/** Query keys. `['ai']` is also invalidated when preferences change elsewhere. */
export const aiKeys = {
  all: ['ai'] as const,
  settings: ['ai', 'settings'] as const,
  models: ['ai', 'models'] as const,
};

export const useAiSettingsQuery = () =>
  useQuery({
    queryKey: aiKeys.settings,
    queryFn: () => call('getAiSettings'),
    staleTime: 5 * 60_000,
  });

/** The stored settings, or the off-by-default ones while loading or on error. */
export function useAiSettings(): AiSettings {
  return useAiSettingsQuery().data ?? DEFAULT_AI_SETTINGS;
}

/** Whether AI features are shown at all: on, and a model chosen. */
export function useAiReady(): boolean {
  const s = useAiSettings();
  return s.enabled && s.model !== null;
}

export function useUpdateAiSettings() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: AiSettings) => call('updateAiSettings', { body }),
    onSuccess: (data) => {
      const prev = qc.getQueryData<AiSettings>(aiKeys.settings);
      qc.setQueryData(aiKeys.settings, data);
      // Another server (or none): the model list no longer applies.
      if (prev?.endpoint !== data.endpoint || !data.enabled)
        qc.removeQueries({ queryKey: aiKeys.models });
    },
  });
}

/** Models of the local server; fetched only on request ("Test connection"). */
export const useAiModels = (enabled: boolean) =>
  useQuery({
    queryKey: aiKeys.models,
    queryFn: ({ signal }) => call('listAiModels', { signal }),
    enabled,
    retry: false,
    staleTime: 60_000,
  });

/** Display text for a failed AI call. Fixed server messages only; never model output. */
export function aiErrorMessage(e: unknown): string {
  if (isApiError(e, 'rate_limited'))
    return 'The local model is busy with other requests. Try again in a moment.';
  if (isApiError(e, 'unavailable')) return e.message || 'The local model didn’t answer.';
  return errorMessage(e);
}

export type TaskState =
  | { status: 'idle' }
  | { status: 'running'; task: AiTask }
  | { status: 'done'; task: AiTask; result: AiTaskResult }
  | { status: 'error'; task: AiTask; message: string };

/**
 * Runs one AI task at a time for a conversation. `cancel()` stops the request
 * and asks the server to stop the model; unmounting cancels too.
 */
export function useAiTask(conversationId: ConversationId | null) {
  const [state, setState] = useState<TaskState>({ status: 'idle' });
  const current = useRef<{ taskId: OperationId; abort: AbortController } | null>(null);

  const stop = useCallback(() => {
    const c = current.current;
    current.current = null;
    if (!c) return;
    c.abort.abort();
    void call('cancelAiTask', { params: { taskId: c.taskId } }).catch(() => undefined);
  }, []);

  const run = useCallback(
    async (task: AiTask) => {
      if (!conversationId) return;
      stop();
      const taskId = newOperationId();
      const abort = new AbortController();
      current.current = { taskId, abort };
      setState({ status: 'running', task });
      try {
        const result = await call('runAiTask', {
          body: { taskId, task, conversationId },
          signal: abort.signal,
        });
        if (current.current?.taskId !== taskId) return;
        current.current = null;
        setState({ status: 'done', task, result });
      } catch (e) {
        if (current.current?.taskId !== taskId) return;
        current.current = null;
        setState({ status: 'error', task, message: aiErrorMessage(e) });
      }
    },
    [conversationId, stop],
  );

  const cancel = useCallback(() => {
    stop();
    setState({ status: 'idle' });
  }, [stop]);

  // A different conversation, or leaving it: stop whatever is running.
  useEffect(() => {
    setState({ status: 'idle' });
    return stop;
  }, [conversationId, stop]);

  return { state, run, cancel, dismiss: cancel };
}
