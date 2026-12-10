import * as Dialog from '@radix-ui/react-dialog';
import type { Folder } from '@offtray/contracts';
import { Button, Switch, TextField } from '@offtray/ui';
import { type FormEvent, useId, useState } from 'react';
import { useAccountMap } from '../../api/queries';
import { type RouteRuleIntent, setUi, useUi } from '../../state/app';
import { showToast } from '../../state/toasts';
import {
  byPosition,
  folderErrorText,
  isTopic,
  ruleText,
  SKIP_INBOX_HELP,
  TOPIC_PLURAL,
  useCreateFolder,
  useCreateFolderRule,
  useFolders,
} from './api';
import './folders.css';

/** The "Always move mail from … to…" dialog, opened through `uiStore.routeRule`. */
export function RouteRuleDialogHost() {
  const intent = useUi((s) => s.routeRule);
  const close = () => setUi({ routeRule: null });
  return (
    <Dialog.Root open={intent !== null} onOpenChange={(o) => (o ? undefined : close())}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim" />
        {intent ? (
          <RouteRuleForm key={`${intent.kind}:${intent.value}`} intent={intent} onDone={close} />
        ) : null}
      </Dialog.Portal>
    </Dialog.Root>
  );
}

const NEW = '__new__';

export function routeRuleTitle(intent: Pick<RouteRuleIntent, 'kind' | 'value'>): string {
  if (intent.kind === 'sender') return 'Always move mail from this sender';
  if (intent.kind === 'domain') return `Always move mail from ${intent.value}`;
  return isTopic(intent.value) ? `Move all ${TOPIC_PLURAL[intent.value]}` : 'Move by topic';
}

function RouteRuleForm({ intent, onDone }: { intent: RouteRuleIntent; onDone: () => void }) {
  const ids = useId();
  const { data: folders = [] } = useFolders();
  const accounts = useAccountMap();
  const account = accounts.get(intent.accountId);
  const sorted = byPosition(folders);
  const [folderChoice, setFolderChoice] = useState<string>(intent.folderId ?? sorted[0]?.id ?? NEW);
  // The list may arrive after the dialog opened: fall back to the first folder, then to "new".
  const choice =
    folderChoice === NEW || sorted.some((f) => f.id === folderChoice)
      ? folderChoice
      : (sorted[0]?.id ?? NEW);
  const [newName, setNewName] = useState('');
  const [skipInbox, setSkipInbox] = useState(true);
  // Topics differ between a work and a personal account; senders and domains rarely do.
  const [scope, setScope] = useState<'account' | 'all'>(
    intent.kind === 'topic' ? 'account' : 'all',
  );
  const [applyToExisting, setApplyToExisting] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [nameError, setNameError] = useState<string | null>(null);
  const createFolder = useCreateFolder();
  const createRule = useCreateFolderRule();
  const busy = createFolder.isPending || createRule.isPending;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setNameError(null);
    let folder: Pick<Folder, 'id' | 'name'> | undefined = sorted.find((f) => f.id === choice);
    if (choice === NEW) {
      if (!newName.trim()) {
        setNameError('Give the folder a name.');
        return;
      }
      try {
        folder = await createFolder.mutateAsync({
          name: newName.trim(),
          colorIndex: folders.length % 8,
          skipInbox,
        });
        setFolderChoice(folder.id);
      } catch (err) {
        setNameError(folderErrorText(err, 'name'));
        return;
      }
    }
    if (!folder) return;
    try {
      const result = await createRule.mutateAsync({
        folderId: folder.id,
        body: {
          kind: intent.kind,
          value: intent.value,
          accountId: scope === 'account' ? intent.accountId : null,
          applyToExisting,
        },
      });
      onDone();
      const filed = result.filedConversations;
      showToast({
        tone: 'success',
        message: `${ruleText(result.rule)} now goes to ${folder.name}${
          filed > 0 ? ` · ${filed} ${filed === 1 ? 'conversation' : 'conversations'} moved` : ''
        }`,
      });
    } catch (err) {
      setError(folderErrorText(err, 'value'));
    }
  };

  return (
    <Dialog.Content className="dialog folder-dialog" aria-describedby={`${ids}-what`}>
      <form className="folder-form" onSubmit={(e) => void submit(e)}>
        <Dialog.Title className="dialog__title">{routeRuleTitle(intent)}</Dialog.Title>
        <p id={`${ids}-what`} className="dialog__body">
          {intent.kind === 'sender' ? (
            <>
              New mail from{' '}
              <span className="route-sender">
                {intent.sender?.name ? (
                  <bdi className="route-sender__name" dir="auto">
                    {intent.sender.name}
                  </bdi>
                ) : null}{' '}
                <span className="route-sender__address">{intent.value}</span>
              </span>{' '}
              goes straight to a folder. Only the address counts; the name can be anything.
            </>
          ) : intent.kind === 'domain' ? (
            <>
              New mail from any address at <strong>{intent.value}</strong> or its subdomains goes
              straight to a folder.
            </>
          ) : (
            <>
              Offtray recognizes {isTopic(intent.value) ? TOPIC_PLURAL[intent.value] : 'these'} from
              their headers, on this server. Mail stored before topics were detected isn’t moved by
              this rule.
            </>
          )}
        </p>

        <label className="folder-form__field">
          <span className="folder-form__label">Folder</span>
          <select
            className="ui-input"
            value={choice}
            onChange={(e) => {
              setFolderChoice(e.target.value);
              setError(null);
            }}
          >
            {sorted.map((f) => (
              <option key={f.id} value={f.id}>
                {f.name}
              </option>
            ))}
            <option value={NEW}>New folder…</option>
          </select>
        </label>
        {choice === NEW ? (
          <div className="folder-form__nested">
            <TextField
              label="New folder name"
              value={newName}
              maxLength={64}
              autoFocus
              error={nameError ?? undefined}
              onChange={(e) => {
                setNewName(e.target.value);
                setNameError(null);
              }}
            />
            <Switch
              checked={skipInbox}
              onCheckedChange={setSkipInbox}
              label="Hide from Inbox"
              description={SKIP_INBOX_HELP}
            />
          </div>
        ) : null}

        <fieldset className="folder-form__fieldset">
          <legend className="folder-form__label">Applies to</legend>
          <label className="check-line">
            <input
              type="radio"
              name={`${ids}-scope`}
              checked={scope === 'all'}
              onChange={() => setScope('all')}
            />
            All accounts
          </label>
          <label className="check-line">
            <input
              type="radio"
              name={`${ids}-scope`}
              checked={scope === 'account'}
              onChange={() => setScope('account')}
            />
            <span>
              Only <bdi dir="auto">{account?.displayName ?? 'this account'}</bdi>
              {account ? <span className="check-line__muted"> {account.emailAddress}</span> : null}
            </span>
          </label>
        </fieldset>

        <label className="check-line">
          <input
            type="checkbox"
            checked={applyToExisting}
            onChange={(e) => setApplyToExisting(e.target.checked)}
          />
          Also move matching conversations already in the Inbox
        </label>

        {error ? (
          <p className="folder-form__error" role="alert">
            {error}
          </p>
        ) : null}
        <p className="folder-form__note">
          Mail stays in your provider’s inbox; only Offtray’s views change. Other mail apps don’t
          see folders.
        </p>
        <div className="dialog__actions">
          <Button type="button" variant="ghost" onClick={onDone}>
            Cancel
          </Button>
          <Button type="submit" variant="primary" disabled={busy}>
            Create rule
          </Button>
        </div>
      </form>
    </Dialog.Content>
  );
}
