import './ai.css';
import type { Draft } from '@offtray/contracts';
import { Button, Spinner } from '@offtray/ui';
import { Sparkles } from 'lucide-react';
import { useAiReady, useAiTask } from './api';

/**
 * "Suggest reply" in the composer. The suggestion is shown for review first;
 * only "Insert" puts it into the message, as ordinary editable text. Nothing
 * is ever sent or saved by this component itself.
 */
export function AiReplySuggest({
  draft,
  onInsert,
}: {
  draft: Draft;
  onInsert: (text: string) => void;
}) {
  const ready = useAiReady();
  const replying = draft.kind === 'reply' || draft.kind === 'reply_all';
  const conversationId = ready && replying ? draft.conversationId : null;
  const { state, run, cancel, dismiss } = useAiTask(conversationId);
  if (!conversationId) return null;
  return (
    <div className="ai-reply" aria-live="polite">
      {state.status === 'idle' ? (
        <Button
          size="sm"
          variant="ghost"
          icon={<Sparkles />}
          onClick={() => void run('draft_reply')}
        >
          Suggest reply
        </Button>
      ) : null}
      {state.status === 'running' ? (
        <div className="ai-card ai-card--running" aria-busy="true">
          <Spinner size={12} />
          <span>Writing a reply…</span>
          <Button size="sm" variant="secondary" onClick={cancel}>
            Cancel
          </Button>
        </div>
      ) : null}
      {state.status === 'error' ? (
        <div className="ai-card ai-card--error" role="alert">
          <span>{state.message}</span>
          <div className="ai-card__actions">
            <Button size="sm" variant="secondary" onClick={() => void run('draft_reply')}>
              Try again
            </Button>
            <Button size="sm" variant="ghost" onClick={dismiss}>
              Close
            </Button>
          </div>
        </div>
      ) : null}
      {state.status === 'done' && state.result.task === 'draft_reply' ? (
        <div className="ai-card" role="group" aria-label="Suggested reply">
          <p className="ai-text ai-reply__text" data-testid="ai-reply-text">
            {state.result.body}
          </p>
          <p className="ai-card__note">
            Written by {state.result.model} on this computer. Review and edit it before sending.
          </p>
          <div className="ai-card__actions">
            <Button
              size="sm"
              variant="primary"
              onClick={() => {
                if (state.result.task === 'draft_reply') onInsert(state.result.body);
                dismiss();
              }}
            >
              Insert
            </Button>
            <Button size="sm" variant="ghost" onClick={dismiss}>
              Discard
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  );
}
