import './ai.css';
import type {
  AiFolderSuggestion,
  AiLabelSuggestion,
  AiTask,
  AiTaskResult,
  ConversationDetail,
} from '@offtray/contracts';
import { Button, IconButton, Spinner } from '@offtray/ui';
import { Check, FolderSearch, ListChecks, Sparkles, Tags, X } from 'lucide-react';
import { type ReactNode, useState } from 'react';
import { useMailboxes } from '../../api/queries';
import { useCommands } from '../commands/CommandsProvider';
import { triage } from '../commands/commands';
import { useAiReady, useAiTask } from './api';
import { moveToFolder } from '../folders/actions';
import { ruleText, useCreateFolderRule, useFolders, folderErrorText } from '../folders/api';
import { showToast } from '../../state/toasts';

const TASKS: { task: AiTask; label: string; icon: ReactNode }[] = [
  { task: 'summarize', label: 'Summarize', icon: <Sparkles /> },
  { task: 'action_items', label: 'Action items', icon: <ListChecks /> },
  { task: 'suggest_labels', label: 'Suggest labels', icon: <Tags /> },
  { task: 'suggest_folder', label: 'Suggest folder', icon: <FolderSearch /> },
];

const RUNNING_TEXT: Record<AiTask, string> = {
  summarize: 'Summarizing…',
  action_items: 'Finding action items…',
  suggest_labels: 'Choosing labels…',
  draft_reply: 'Writing a reply…',
  suggest_folder: 'Choosing a folder…',
};

const TITLE: Record<AiTask, string> = {
  summarize: 'Summary',
  action_items: 'Action items',
  suggest_labels: 'Suggested labels',
  draft_reply: 'Suggested reply',
  suggest_folder: 'Suggested folder',
};

/**
 * The reader's local AI tools. Hidden entirely unless AI is on and a model is
 * chosen. Everything the model wrote is shown as plain text; nothing is
 * applied without a click on an ordinary action.
 */
export function AiPanel({ detail }: { detail: ConversationDetail }) {
  const ready = useAiReady();
  const { state, run, cancel, dismiss } = useAiTask(ready ? detail.conversation.id : null);
  // Folders are only worth asking about once the owner has made some (ADR 0025).
  const { data: folders } = useFolders(ready);
  if (!ready) return null;
  const tasks = TASKS.filter((t) => t.task !== 'suggest_folder' || (folders?.length ?? 0) > 0);
  const busy = state.status === 'running';
  return (
    <section className="ai-panel" aria-label="Local AI">
      <div className="ai-panel__bar" role="toolbar" aria-label="Local AI tools">
        {tasks.map((t) => (
          <Button
            key={t.task}
            size="sm"
            variant="ghost"
            icon={t.icon}
            disabled={busy}
            aria-pressed={state.status !== 'idle' && state.task === t.task}
            onClick={() => void run(t.task)}
          >
            {t.label}
          </Button>
        ))}
      </div>
      <div aria-live="polite" aria-busy={busy}>
        {state.status === 'running' ? (
          <div className="ai-card ai-card--running">
            <Spinner size={12} />
            <span>{RUNNING_TEXT[state.task]}</span>
            <Button size="sm" variant="secondary" onClick={cancel}>
              Cancel
            </Button>
          </div>
        ) : null}
        {state.status === 'error' ? (
          <div className="ai-card ai-card--error" role="alert">
            <span>{state.message}</span>
            <div className="ai-card__actions">
              <Button size="sm" variant="secondary" onClick={() => void run(state.task)}>
                Try again
              </Button>
              <IconButton label="Dismiss" onClick={dismiss}>
                <X />
              </IconButton>
            </div>
          </div>
        ) : null}
        {state.status === 'done' ? (
          <ResultCard result={state.result} detail={detail} onDismiss={dismiss} />
        ) : null}
      </div>
    </section>
  );
}

function ResultCard({
  result,
  detail,
  onDismiss,
}: {
  result: AiTaskResult;
  detail: ConversationDetail;
  onDismiss: () => void;
}) {
  return (
    <div className="ai-card" data-testid="ai-result">
      <div className="ai-card__head">
        <h3 className="ai-card__title">{TITLE[result.task]}</h3>
        <IconButton label="Dismiss" onClick={onDismiss}>
          <X />
        </IconButton>
      </div>
      {result.task === 'summarize' ? <p className="ai-text">{result.summary}</p> : null}
      {result.task === 'action_items' ? (
        result.items.length === 0 ? (
          <p className="ai-card__note">No action items found.</p>
        ) : (
          <ul className="ai-items">
            {result.items.map((item, i) => (
              <li key={i}>
                <span className="ai-text">{item.text}</span>
                {item.due ? <span className="ai-items__due">Due: {item.due}</span> : null}
              </li>
            ))}
          </ul>
        )
      ) : null}
      {result.task === 'suggest_labels' ? (
        <LabelSuggestions labels={result.labels} detail={detail} />
      ) : null}
      {result.task === 'draft_reply' ? <p className="ai-text">{result.body}</p> : null}
      {result.task === 'suggest_folder' ? (
        <FolderSuggestion folder={result.folder} dropped={result.dropped} detail={detail} />
      ) : null}
      <p className="ai-card__note">
        Written by {result.model} on this computer. It can be wrong; check before relying on it.
        {result.inputTruncated ? ' Only the most recent part of the conversation was read.' : ''}
      </p>
    </div>
  );
}

function LabelSuggestions({
  labels,
  detail,
}: {
  labels: AiLabelSuggestion[];
  detail: ConversationDetail;
}) {
  const { ctx } = useCommands();
  const { data: mailboxes = [] } = useMailboxes();
  const [applied, setApplied] = useState<Set<string>>(() => new Set());
  if (labels.length === 0) return <p className="ai-card__note">No label fits better.</p>;
  const apply = (s: AiLabelSuggestion) => {
    const mailbox = mailboxes.find((m) => m.id === s.mailboxId);
    if (!mailbox) return;
    setApplied((prev) => new Set(prev).add(s.mailboxId));
    const ids = [detail.conversation.id];
    void triage(
      ctx,
      mailbox.kind === 'label'
        ? { type: 'add_label', ids, mailboxId: s.mailboxId, message: `Labelled ${s.name}` }
        : { type: 'move', ids, mailboxId: s.mailboxId, message: `Moved to ${s.name}` },
    );
  };
  return (
    <ul className="ai-labels">
      {labels.map((s) => {
        const mailbox = mailboxes.find((m) => m.id === s.mailboxId);
        const done = applied.has(s.mailboxId);
        const verb = mailbox?.kind === 'folder' ? 'Move to' : 'Add';
        return (
          <li key={s.mailboxId}>
            <span className="ai-labels__name">{s.name}</span>
            <Button
              size="sm"
              variant="secondary"
              disabled={done || !mailbox}
              icon={done ? <Check /> : undefined}
              aria-label={done ? `${s.name} applied` : `${verb} ${s.name}`}
              onClick={() => apply(s)}
            >
              {done ? 'Applied' : verb}
            </Button>
          </li>
        );
      })}
    </ul>
  );
}

/**
 * The model's folder choice, shown as a suggestion. Nothing is filed or
 * routed until the owner clicks one of the ordinary actions.
 */
function FolderSuggestion({
  folder: suggestion,
  dropped,
  detail,
}: {
  folder: AiFolderSuggestion | null;
  dropped: number;
  detail: ConversationDetail;
}) {
  const { ctx } = useCommands();
  const { data: folders = [] } = useFolders();
  const createRule = useCreateFolderRule();
  const [moved, setMoved] = useState(false);
  const [ruled, setRuled] = useState(false);
  // Validated again here: only a folder that exists now can be applied.
  const folder = suggestion ? folders.find((f) => f.id === suggestion.folderId) : undefined;
  const last = detail.messages.filter((m) => !m.isDraft).at(-1);
  const sender = last?.from?.address.trim().toLowerCase();
  if (!suggestion || !folder) {
    return (
      <p className="ai-card__note">
        {dropped > 0
          ? 'The model named a folder that doesn’t exist, so it was ignored.'
          : 'No folder fits this conversation.'}
      </p>
    );
  }
  const inIt = detail.conversation.folderId === folder.id;
  const alwaysForSender = async () => {
    if (!sender || !last) return;
    try {
      await createRule.mutateAsync({
        folderId: folder.id,
        body: { kind: 'sender', value: sender, accountId: null, applyToExisting: false },
      });
      setRuled(true);
      showToast({
        tone: 'success',
        message: `${ruleText({ kind: 'sender', value: sender })} now goes to ${folder.name}`,
      });
    } catch (e) {
      showToast({ tone: 'danger', message: folderErrorText(e, 'value') });
    }
  };
  return (
    <div className="ai-folder">
      <p>
        Suggestion: <span className="ai-labels__name">{folder.name}</span>
      </p>
      <div className="ai-card__actions">
        <Button
          size="sm"
          variant="secondary"
          disabled={moved || inIt}
          icon={moved || inIt ? <Check /> : undefined}
          aria-label={moved || inIt ? `In ${folder.name}` : `Move here: ${folder.name}`}
          onClick={() => {
            setMoved(true);
            void moveToFolder(ctx, [detail.conversation.id], folder);
          }}
        >
          {moved || inIt ? 'In this folder' : 'Move here'}
        </Button>
        {sender ? (
          <Button
            size="sm"
            variant="ghost"
            disabled={ruled || createRule.isPending}
            icon={ruled ? <Check /> : undefined}
            title={`New mail from ${sender} goes to ${folder.name}`}
            onClick={() => void alwaysForSender()}
          >
            {ruled ? 'Rule added' : 'Always for this sender'}
          </Button>
        ) : null}
      </div>
    </div>
  );
}
