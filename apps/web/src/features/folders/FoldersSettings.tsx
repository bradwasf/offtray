import * as Popover from '@radix-ui/react-popover';
import type { AccountId, Folder, FolderRuleKind } from '@offtray/contracts';
import {
  ACCOUNT_COLOR_NAMES,
  AccountDot,
  Button,
  IconButton,
  Spinner,
  Switch,
  TextField,
} from '@offtray/ui';
import { ArrowDown, ArrowUp, Trash, X } from 'lucide-react';
import { type FormEvent, useEffect, useId, useRef, useState } from 'react';
import { useAccountMap, useAccounts } from '../../api/queries';
import { setUi, useUi } from '../../state/app';
import { showToast } from '../../state/toasts';
import {
  accountText,
  APP_ONLY_NOTE,
  byPosition,
  folderErrorText,
  RULE_KIND_LABEL,
  ruleText,
  SKIP_INBOX_HELP,
  TOPIC_LABEL,
  useCreateFolder,
  useCreateFolderRule,
  useDeleteFolderRule,
  useFolders,
  useUpdateFolder,
} from './api';
import { ColourChoice, useDeleteFolderFlow } from './FolderDialog';
import './folders.css';

/** Settings › Folders: create, reorder, edit and delete folders and their routing rules. */
export function FoldersSettings() {
  const { data: folders, isPending, isError } = useFolders();
  const focusId = useUi((s) => s.settingsFolderId);
  const sorted = byPosition(folders ?? []);
  return (
    <section className="settings__section folder-settings" aria-labelledby="folders-h2">
      <h2 id="folders-h2" className="settings__h2">
        Folders
      </h2>
      <p className="settings__lead">
        {APP_ONLY_NOTE} Routed mail stays in your provider’s inbox; only Offtray’s views change.
      </p>
      {isPending ? <Spinner label="Loading folders" /> : null}
      {isError ? <p className="text-danger">Couldn’t load folders.</p> : null}
      {sorted.map((f, i) => (
        <FolderCard
          key={f.id}
          folder={f}
          first={i === 0}
          last={i === sorted.length - 1}
          focus={focusId === f.id}
        />
      ))}
      <NewFolderForm count={sorted.length} />
    </section>
  );
}

function NewFolderForm({ count }: { count: number }) {
  const create = useCreateFolder();
  const [name, setName] = useState('');
  const [skipInbox, setSkipInbox] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!name.trim()) {
      setError('Give the folder a name.');
      return;
    }
    try {
      await create.mutateAsync({ name: name.trim(), colorIndex: count % 8, skipInbox });
      setName('');
      setSkipInbox(false);
      setError(null);
    } catch (err) {
      setError(folderErrorText(err, 'name'));
    }
  };
  return (
    <form className="folder-new" aria-label="New folder" onSubmit={(e) => void submit(e)}>
      <h3 className="settings__h3">New folder</h3>
      <TextField
        label="Name"
        value={name}
        maxLength={64}
        error={error ?? undefined}
        onChange={(e) => {
          setName(e.target.value);
          setError(null);
        }}
      />
      <Switch
        checked={skipInbox}
        onCheckedChange={setSkipInbox}
        label="Hide from Inbox"
        description={SKIP_INBOX_HELP}
      />
      <div>
        <Button type="submit" variant="primary" size="sm" disabled={create.isPending}>
          Create folder
        </Button>
      </div>
    </form>
  );
}

function FolderCard({
  folder: f,
  first,
  last,
  focus,
}: {
  folder: Folder;
  first: boolean;
  last: boolean;
  focus: boolean;
}) {
  const update = useUpdateFolder();
  const deleteFolder = useDeleteFolderFlow();
  const deleteRule = useDeleteFolderRule();
  const accounts = useAccountMap();
  const [name, setName] = useState(f.name);
  const [nameError, setNameError] = useState<string | null>(null);
  const ref = useRef<HTMLElement>(null);
  const headingId = useId();

  useEffect(() => setName(f.name), [f.name]);
  // Opened from a folder's "Manage rules…": bring that folder into view, once.
  useEffect(() => {
    if (!focus) return;
    ref.current?.scrollIntoView({ block: 'nearest' });
    ref.current?.focus({ preventScroll: true });
    setUi({ settingsFolderId: null });
  }, [focus]);

  const rename = async () => {
    const trimmed = name.trim();
    if (!trimmed) {
      setNameError('A folder needs a name.');
      return;
    }
    if (trimmed === f.name) return;
    try {
      await update.mutateAsync({ folderId: f.id, body: { name: trimmed } });
      setNameError(null);
    } catch (err) {
      setNameError(folderErrorText(err, 'name'));
    }
  };
  const patch = (body: { colorIndex?: number; skipInbox?: boolean; position?: number }) =>
    update.mutate(
      { folderId: f.id, body },
      { onError: (e) => showToast({ tone: 'danger', message: folderErrorText(e) }) },
    );

  return (
    <article className="folder-card" aria-labelledby={headingId} ref={ref} tabIndex={-1}>
      <h3 id={headingId} className="ui-visually-hidden">
        {f.name}
      </h3>
      <div className="folder-card__head">
        <Popover.Root>
          <Popover.Trigger asChild>
            <button
              type="button"
              className="color-button"
              aria-label={`Folder colour: ${ACCOUNT_COLOR_NAMES[f.colorIndex] ?? ''}. Change`}
            >
              <AccountDot colorIndex={f.colorIndex} />
            </button>
          </Popover.Trigger>
          <Popover.Portal>
            <Popover.Content className="menu color-menu" sideOffset={6}>
              <ColourChoice
                label="Folder colour"
                value={f.colorIndex}
                onChange={(colorIndex) => patch({ colorIndex })}
              />
            </Popover.Content>
          </Popover.Portal>
        </Popover.Root>
        <TextField
          className="folder-card__name"
          label={<span className="ui-visually-hidden">Folder name</span>}
          value={name}
          maxLength={64}
          error={nameError ?? undefined}
          onChange={(e) => {
            setName(e.target.value);
            setNameError(null);
          }}
          onBlur={() => void rename()}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              void rename();
            }
          }}
        />
        <span className="folder-card__count">
          {f.totalCount.toLocaleString('en-US')}{' '}
          {f.totalCount === 1 ? 'conversation' : 'conversations'}
        </span>
        <IconButton
          size="sm"
          label={`Move ${f.name} up`}
          disabled={first}
          onClick={() => patch({ position: Math.max(0, f.position - 1) })}
        >
          <ArrowUp />
        </IconButton>
        <IconButton
          size="sm"
          label={`Move ${f.name} down`}
          disabled={last}
          onClick={() => patch({ position: f.position + 1 })}
        >
          <ArrowDown />
        </IconButton>
        <IconButton size="sm" label={`Delete ${f.name}…`} onClick={() => void deleteFolder(f)}>
          <Trash />
        </IconButton>
      </div>
      <Switch
        checked={f.skipInbox}
        onCheckedChange={(skipInbox) => patch({ skipInbox })}
        label="Hide from Inbox"
        description={SKIP_INBOX_HELP}
      />
      <div className="folder-card__rules">
        <h4 className="setting-row__label">Rules</h4>
        {f.rules.length === 0 ? (
          <p className="setting-row__hint">
            No rules yet. Add one below, or use “Always move mail from…” on a message.
          </p>
        ) : (
          <ul className="folder-card__rules" aria-label={`Rules of ${f.name}`}>
            {f.rules.map((r) => (
              <li key={r.id} className="folder-rule">
                <span className="folder-rule__text">{ruleText(r)}</span>
                <span className="folder-rule__scope">{accountText(r.accountId, accounts)}</span>
                <IconButton
                  size="sm"
                  label={`Delete rule: ${ruleText(r)}`}
                  disabled={deleteRule.isPending}
                  onClick={() =>
                    deleteRule.mutate(
                      { folderId: f.id, ruleId: r.id },
                      {
                        onError: (e) =>
                          showToast({ tone: 'danger', message: folderErrorText(e, 'value') }),
                      },
                    )
                  }
                >
                  <X />
                </IconButton>
              </li>
            ))}
          </ul>
        )}
        <AddRuleForm folder={f} />
        <p className="setting-row__hint">
          The most specific rule wins: a sender, then the longest domain, then a topic. Deleting a
          rule leaves mail it already moved where it is.
        </p>
      </div>
    </article>
  );
}

function AddRuleForm({ folder }: { folder: Folder }) {
  const ids = useId();
  const { data: accounts = [] } = useAccounts();
  const create = useCreateFolderRule();
  const [kind, setKind] = useState<FolderRuleKind>('sender');
  const [value, setValue] = useState('');
  const [topic, setTopic] = useState<keyof typeof TOPIC_LABEL>('newsletter');
  const [account, setAccount] = useState<string>('');
  const [applyToExisting, setApplyToExisting] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const v = kind === 'topic' ? topic : value.trim();
    if (!v) {
      setError(kind === 'sender' ? 'Enter an email address.' : 'Enter a domain.');
      return;
    }
    try {
      const result = await create.mutateAsync({
        folderId: folder.id,
        body: {
          kind,
          value: v,
          accountId: account ? (account as AccountId) : null,
          applyToExisting,
        },
      });
      setValue('');
      setError(null);
      const n = result.filedConversations;
      showToast({
        tone: 'success',
        message: `Rule added to ${folder.name}${
          n > 0 ? ` · ${n} ${n === 1 ? 'conversation' : 'conversations'} moved` : ''
        }`,
      });
    } catch (err) {
      setError(folderErrorText(err, 'value'));
    }
  };

  return (
    <form
      className="folder-rule-form"
      aria-label={`Add a rule to ${folder.name}`}
      onSubmit={(e) => void submit(e)}
    >
      <label className="folder-form__field">
        <span className="folder-form__label">Kind</span>
        <select
          className="ui-input"
          value={kind}
          onChange={(e) => {
            setKind(e.target.value as FolderRuleKind);
            setError(null);
          }}
        >
          {(Object.keys(RULE_KIND_LABEL) as FolderRuleKind[]).map((k) => (
            <option key={k} value={k}>
              {RULE_KIND_LABEL[k]}
            </option>
          ))}
        </select>
      </label>
      {kind === 'topic' ? (
        <label className="folder-form__field">
          <span className="folder-form__label">Topic</span>
          <select
            className="ui-input"
            value={topic}
            onChange={(e) => setTopic(e.target.value as keyof typeof TOPIC_LABEL)}
          >
            {(Object.keys(TOPIC_LABEL) as (keyof typeof TOPIC_LABEL)[]).map((t) => (
              <option key={t} value={t}>
                {TOPIC_LABEL[t]}
              </option>
            ))}
          </select>
        </label>
      ) : (
        <div className="folder-form__field">
          <label className="folder-form__label" htmlFor={`${ids}-value`}>
            {kind === 'sender' ? 'Address' : 'Domain'}
          </label>
          <input
            id={`${ids}-value`}
            className="ui-input"
            value={value}
            maxLength={320}
            inputMode="email"
            autoCapitalize="off"
            spellCheck={false}
            placeholder={kind === 'sender' ? 'name@example.com' : 'example.com'}
            aria-invalid={error ? true : undefined}
            aria-describedby={error ? `${ids}-err` : undefined}
            onChange={(e) => {
              setValue(e.target.value);
              setError(null);
            }}
          />
        </div>
      )}
      <label className="folder-form__field">
        <span className="folder-form__label">Account</span>
        <select className="ui-input" value={account} onChange={(e) => setAccount(e.target.value)}>
          <option value="">All accounts</option>
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>
              {a.displayName} ({a.emailAddress})
            </option>
          ))}
        </select>
      </label>
      <Button type="submit" size="sm" disabled={create.isPending}>
        Add rule
      </Button>
      <label className="check-line folder-rule-form__check">
        <input
          type="checkbox"
          checked={applyToExisting}
          onChange={(e) => setApplyToExisting(e.target.checked)}
        />
        Also move matching conversations already in the Inbox
      </label>
      {error ? (
        <p id={`${ids}-err`} className="folder-form__error folder-rule-form__error" role="alert">
          {error}
        </p>
      ) : null}
    </form>
  );
}
