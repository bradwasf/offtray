import * as Dialog from '@radix-ui/react-dialog';
import type { ConversationId, Mailbox } from '@offtray/contracts';
import { Button, Kbd } from '@offtray/ui';
import { Folder, Tag } from 'lucide-react';
import { type KeyboardEvent, useMemo, useState } from 'react';
import { useMailboxes, usePrefs } from '../../api/queries';
import { cx } from '../../lib/cx';
import { parseLocalDateTime, snoozePresets, toLocalInputValue } from '../../lib/snooze';
import { formatUpcoming } from '../../lib/time';
import { setUi, useUi } from '../../state/app';
import { showToast } from '../../state/toasts';
import { findSummary, triage } from '../commands/commands';
import { useCommands } from '../commands/CommandsProvider';
import { fuzzyScore } from './CommandPalette';
import { ConfirmHost } from './Confirm';
import { LinkDialogHost } from '../reader/LinkDialog';

export function Pickers() {
  const picker = useUi((s) => s.picker);
  const close = () => setUi({ picker: null });
  return (
    <>
      <Dialog.Root open={picker !== null} onOpenChange={(o) => (o ? undefined : close())}>
        <Dialog.Portal>
          <Dialog.Overlay className="dialog-scrim dialog-scrim--light" />
          {picker?.type === 'snooze' ? <SnoozePicker ids={picker.ids} onDone={close} /> : null}
          {picker?.type === 'move' ? <MovePicker ids={picker.ids} onDone={close} /> : null}
        </Dialog.Portal>
      </Dialog.Root>
      <ConfirmHost />
      <LinkDialogHost />
    </>
  );
}

function useListKeys(count: number, onEnter: (i: number) => void) {
  const [index, setIndex] = useState(0);
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === 'ArrowDown') setIndex((i) => Math.min(count - 1, i + 1));
    else if (e.key === 'ArrowUp') setIndex((i) => Math.max(0, i - 1));
    else if (e.key === 'Enter' && (e.target as HTMLElement).tagName !== 'BUTTON') onEnter(index);
    else return;
    e.preventDefault();
  };
  return { index, setIndex, onKeyDown };
}

function SnoozePicker({ ids, onDone }: { ids: ConversationId[]; onDone: () => void }) {
  const prefs = usePrefs();
  const { ctx } = useCommands();
  const now = useMemo(() => new Date(), []);
  const presets = useMemo(() => snoozePresets(now, prefs), [now, prefs]);
  const [custom, setCustom] = useState(() =>
    toLocalInputValue(new Date(now.getTime() + 24 * 3_600_000), prefs.timezone),
  );
  const customAt = parseLocalDateTime(custom, prefs.timezone);
  const customValid = customAt !== null && customAt.getTime() > Date.now();

  const snooze = (at: Date, label: string) => {
    onDone();
    void triage(ctx, {
      type: 'snooze',
      ids,
      snoozeUntil: at.toISOString(),
      message: `Snoozed until ${label}`,
    });
  };
  const keys = useListKeys(presets.length, (i) => {
    const p = presets[i];
    if (p) snooze(p.at, p.detail);
  });

  return (
    <Dialog.Content className="picker" aria-describedby="snooze-note" onKeyDown={keys.onKeyDown}>
      <Dialog.Title className="picker__title">
        Snooze {ids.length > 1 ? `${ids.length} conversations` : 'until'}
      </Dialog.Title>
      <ul
        className="picker__list"
        role="listbox"
        aria-label="Snooze until"
        aria-activedescendant={`snz-${keys.index}`}
        tabIndex={0}
        autoFocus
      >
        {presets.map((p, i) => (
          <li
            key={p.id}
            id={`snz-${i}`}
            role="option"
            aria-selected={i === keys.index}
            className={cx('picker__item', i === keys.index && 'is-active')}
            onMouseMove={() => keys.setIndex(i)}
            onClick={() => snooze(p.at, p.detail)}
          >
            <span>{p.label}</span>
            <span className="picker__detail">{p.detail}</span>
          </li>
        ))}
      </ul>
      <form
        className="picker__custom"
        onSubmit={(e) => {
          e.preventDefault();
          if (customAt && customValid)
            snooze(customAt, formatUpcoming(customAt, new Date(), prefs.timezone));
        }}
      >
        <label htmlFor="snooze-custom">Date and time</label>
        <input
          id="snooze-custom"
          type="datetime-local"
          className="ui-input"
          value={custom}
          onChange={(e) => setCustom(e.target.value)}
        />
        <Button type="submit" size="sm" variant="primary" disabled={!customValid}>
          Snooze
        </Button>
      </form>
      <p id="snooze-note" className="picker__note">
        Times are in {prefs.timezone}. Snoozes are kept by this app; other mail apps still show the
        conversation in the inbox.
      </p>
    </Dialog.Content>
  );
}

function MovePicker({ ids, onDone }: { ids: ConversationId[]; onDone: () => void }) {
  const { ctx } = useCommands();
  const { data: mailboxes = [] } = useMailboxes();
  const [query, setQuery] = useState('');
  const accountIds = new Set(ids.map((id) => findSummary(ctx.qc, id)?.accountId).filter(Boolean));
  const single = accountIds.size === 1 ? [...accountIds][0] : null;
  const options = useMemo(() => {
    const pool = mailboxes.filter(
      (m) => m.selectable && m.accountId === single && m.role !== 'drafts' && m.role !== 'all',
    );
    if (!query.trim()) return pool;
    return pool
      .map((m) => ({ m, s: fuzzyScore(query, m.path.join(' ')) }))
      .filter((x) => x.s >= 0)
      .sort((a, b) => b.s - a.s)
      .map((x) => x.m);
  }, [mailboxes, single, query]);

  const move = (m: Mailbox) => {
    onDone();
    void triage(ctx, {
      type: 'move',
      ids,
      mailboxId: m.id,
      message: `Moved to ${m.path.join(' / ')}`,
    });
  };
  const keys = useListKeys(options.length, (i) => {
    const m = options[i];
    if (m) move(m);
  });

  if (!single) {
    queueMicrotask(() => {
      onDone();
      showToast({ message: 'Move conversations from one account at a time.' });
    });
    return null;
  }

  return (
    <Dialog.Content className="picker" aria-describedby={undefined} onKeyDown={keys.onKeyDown}>
      <Dialog.Title className="picker__title">Move to</Dialog.Title>
      <input
        className="ui-input picker__search"
        placeholder="Folder or label"
        aria-label="Find a folder or label"
        autoFocus
        value={query}
        role="combobox"
        aria-expanded="true"
        aria-controls="move-list"
        aria-activedescendant={options[keys.index] ? `mv-${keys.index}` : undefined}
        onChange={(e) => {
          setQuery(e.target.value);
          keys.setIndex(0);
        }}
      />
      <ul className="picker__list" id="move-list" role="listbox" aria-label="Folders and labels">
        {options.length === 0 ? <li className="picker__empty">No matching folders</li> : null}
        {options.map((m, i) => (
          <li
            key={m.id}
            id={`mv-${i}`}
            role="option"
            aria-selected={i === keys.index}
            className={cx('picker__item', i === keys.index && 'is-active')}
            onMouseMove={() => keys.setIndex(i)}
            onClick={() => move(m)}
          >
            <span className="picker__icon" aria-hidden="true">
              {m.kind === 'label' ? <Tag /> : <Folder />}
            </span>
            <span dir="auto">{m.path.join(' / ')}</span>
          </li>
        ))}
      </ul>
      <p className="picker__note">
        <Kbd>↑</Kbd> <Kbd>↓</Kbd> to choose, <Kbd>↩</Kbd> to move
      </p>
    </Dialog.Content>
  );
}
