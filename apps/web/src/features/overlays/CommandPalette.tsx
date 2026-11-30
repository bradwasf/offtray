import * as Dialog from '@radix-ui/react-dialog';
import { Kbd } from '@offtray/ui';
import { Search } from 'lucide-react';
import { type KeyboardEvent, useEffect, useMemo, useRef, useState } from 'react';
import { useAccounts, useMailboxes } from '../../api/queries';
import { cx } from '../../lib/cx';
import { keyLabel } from '../../lib/keyboard';
import { navigate, setUi, useUi } from '../../state/app';
import type { Command } from '../commands/commands';
import { useCommands } from '../commands/CommandsProvider';

interface Entry {
  id: string;
  label: string;
  section: string;
  keys?: readonly string[];
  hay: string;
  run: () => void;
}

/** Subsequence match with a bonus for word starts; returns -1 when it doesn't match. */
export function fuzzyScore(query: string, text: string): number {
  const q = query.toLowerCase().trim();
  if (!q) return 0;
  const t = text.toLowerCase();
  if (t.includes(q)) return 100 - t.indexOf(q);
  let score = 0;
  let ti = 0;
  for (const ch of q) {
    if (ch === ' ') continue;
    const found = t.indexOf(ch, ti);
    if (found < 0) return -1;
    score += found === 0 || t[found - 1] === ' ' ? 5 : 1;
    ti = found + 1;
  }
  return score;
}

export function CommandPalette() {
  const open = useUi((s) => s.palette);
  const { commands } = useCommands();
  const { data: accounts = [] } = useAccounts();
  const { data: mailboxes = [] } = useMailboxes();
  const [query, setQuery] = useState('');
  const [index, setIndex] = useState(0);
  const listRef = useRef<HTMLUListElement>(null);

  useEffect(() => {
    if (open) {
      setQuery('');
      setIndex(0);
    }
  }, [open]);

  const entries = useMemo<Entry[]>(() => {
    const fromCommands = commands
      .filter((c: Command) => c.id !== 'palette' && c.available())
      .map((c) => ({
        id: c.id,
        label: c.label,
        section: c.section,
        keys: c.keys,
        hay: `${c.label} ${c.aliases ?? ''}`,
        run: c.run,
      }));
    const folders = mailboxes
      .filter((m) => m.selectable && !m.role)
      .map((m) => {
        const acct = accounts.find((a) => a.id === m.accountId);
        const label = `${m.path.join(' / ')}`;
        return {
          id: `mb-${m.id}`,
          label: acct ? `${label} · ${acct.displayName}` : label,
          section: 'Folders and labels',
          hay: `${label} ${acct?.displayName ?? ''}`,
          run: () => navigate({ kind: 'mailbox', mailboxId: m.id, accountId: m.accountId }),
        };
      });
    const accts = accounts.map((a) => ({
      id: `acct-${a.id}`,
      label: `${a.displayName} inbox`,
      section: 'Accounts',
      hay: `${a.displayName} ${a.emailAddress} account inbox`,
      run: () => navigate({ kind: 'view', view: 'inbox', accountId: a.id }),
    }));
    return [...fromCommands, ...accts, ...folders];
    // `open` re-evaluates availability each time the palette opens.
  }, [commands, accounts, mailboxes, open]);

  const results = useMemo(() => {
    if (!query.trim()) return entries.slice(0, 60);
    return entries
      .map((e) => ({ e, s: fuzzyScore(query, e.hay) }))
      .filter((x) => x.s >= 0)
      .sort((a, b) => b.s - a.s)
      .slice(0, 40)
      .map((x) => x.e);
  }, [entries, query]);

  const run = (e: Entry | undefined) => {
    if (!e) return;
    setUi({ palette: false });
    // Let the dialog restore focus before the command moves it.
    setTimeout(e.run, 0);
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === 'ArrowDown') setIndex((i) => Math.min(results.length - 1, i + 1));
    else if (e.key === 'ArrowUp') setIndex((i) => Math.max(0, i - 1));
    else if (e.key === 'Enter') run(results[index]);
    else return;
    e.preventDefault();
  };

  useEffect(() => {
    listRef.current?.querySelector(`[data-index="${index}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [index]);

  let lastSection = '';
  return (
    <Dialog.Root open={open} onOpenChange={(o) => setUi({ palette: o })}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim dialog-scrim--light" />
        <Dialog.Content className="palette" aria-describedby={undefined} onKeyDown={onKeyDown}>
          <Dialog.Title className="ui-visually-hidden">Command palette</Dialog.Title>
          <div className="palette__search">
            <Search aria-hidden="true" />
            <input
              autoFocus
              className="palette__input"
              placeholder="Type a command or go to…"
              role="combobox"
              aria-expanded="true"
              aria-controls="palette-list"
              aria-activedescendant={results[index] ? `palette-${index}` : undefined}
              aria-label="Command"
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setIndex(0);
              }}
            />
            <Kbd>esc</Kbd>
          </div>
          <ul
            className="palette__list"
            id="palette-list"
            role="listbox"
            aria-label="Commands"
            ref={listRef}
          >
            {results.length === 0 ? <li className="palette__empty">No matching commands</li> : null}
            {results.map((r, i) => {
              const header = r.section !== lastSection && !query ? r.section : null;
              lastSection = r.section;
              return [
                header ? (
                  <li key={`h-${header}`} className="palette__section" role="presentation">
                    {header}
                  </li>
                ) : null,
                <li
                  key={r.id}
                  id={`palette-${i}`}
                  data-index={i}
                  role="option"
                  aria-selected={i === index}
                  className={cx('palette__item', i === index && 'is-active')}
                  onMouseMove={() => setIndex(i)}
                  onClick={() => run(r)}
                >
                  <span className="palette__label">{r.label}</span>
                  {r.keys?.[0] ? (
                    <span className="palette__keys" aria-hidden="true">
                      {keyLabel(r.keys[0]).map((k, j) => (
                        <Kbd key={`${k}${j}`}>{k}</Kbd>
                      ))}
                    </span>
                  ) : null}
                </li>,
              ];
            })}
          </ul>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
