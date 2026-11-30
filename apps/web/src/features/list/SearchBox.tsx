import { IconButton, Kbd } from '@offtray/ui';
import { Search, X } from 'lucide-react';
import { type KeyboardEvent, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { navigate, navStore, useNav, useUi } from '../../state/app';

/** Recent queries live in memory only (never persisted): they can contain names and subjects. */
const recent: string[] = [];

const HINTS: { token: string; help: string }[] = [
  { token: 'from:', help: 'Sender name or address' },
  { token: 'to:', help: 'Recipient' },
  { token: 'subject:', help: 'Words in the subject' },
  { token: 'is:unread', help: 'Unread only' },
  { token: 'is:starred', help: 'Starred only' },
  { token: 'has:attachment', help: 'With attachments' },
  { token: 'in:', help: 'inbox, done, sent, trash…' },
  { token: 'after:', help: 'Date, e.g. 2026-01-31' },
  { token: 'before:', help: 'Date, e.g. 2026-01-31' },
];

export function SearchBox({ onActiveChange }: { onActiveChange: (active: boolean) => void }) {
  const location = useNav((s) => s.location);
  const focusToken = useUi((s) => s.searchFocusToken);
  const current = location.kind === 'search' ? location.q : '';
  const [open, setOpen] = useState(location.kind === 'search');
  const [value, setValue] = useState(current);
  const [hint, setHint] = useState(-1);
  const [focused, setFocused] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const listId = useId();

  // Layout effects so focus lands before the next key press: fast typists must not lose characters.
  const [focusPending, setFocusPending] = useState(false);
  useLayoutEffect(() => {
    if (focusToken === 0) return;
    setOpen(true);
    setFocusPending(true);
  }, [focusToken]);
  useLayoutEffect(() => {
    if (!open || !focusPending) return;
    inputRef.current?.focus();
    inputRef.current?.select();
    setFocusPending(false);
  }, [open, focusPending]);

  useEffect(() => {
    setValue(current);
    if (location.kind === 'search') setOpen(true);
  }, [current, location.kind]);

  useEffect(() => onActiveChange(open), [open, onActiveChange]);

  const lastWord = value.split(/\s+/).at(-1) ?? '';
  const suggestions = [
    ...HINTS.filter(
      (h) =>
        lastWord.length > 0 && h.token.startsWith(lastWord.toLowerCase()) && h.token !== lastWord,
    ).map((h) => ({ kind: 'hint' as const, ...h })),
    ...(value.trim() === ''
      ? recent.slice(0, 5).map((q) => ({ kind: 'recent' as const, token: q, help: 'Recent' }))
      : []),
    ...(value.trim() === '' ? HINTS.slice(0, 6).map((h) => ({ kind: 'hint' as const, ...h })) : []),
  ];
  const showList = open && focused && suggestions.length > 0;

  const submit = (q: string) => {
    const query = q.trim();
    if (!query) return;
    const i = recent.indexOf(query);
    if (i >= 0) recent.splice(i, 1);
    recent.unshift(query);
    recent.length = Math.min(recent.length, 8);
    navigate({
      kind: 'search',
      q: query,
      accountId: location.kind === 'view' ? location.accountId : undefined,
    });
    setHint(-1);
  };

  const apply = (s: (typeof suggestions)[number]) => {
    if (s.kind === 'recent') {
      setValue(s.token);
      submit(s.token);
      return;
    }
    const words = value.split(/(\s+)/);
    if (lastWord && s.token.startsWith(lastWord.toLowerCase())) words[words.length - 1] = s.token;
    else words.push(value && !value.endsWith(' ') ? ` ${s.token}` : s.token);
    const next = words.join('');
    setValue(next.endsWith(':') ? next : `${next} `);
    setHint(-1);
    inputRef.current?.focus();
  };

  const close = () => {
    setOpen(false);
    setValue('');
    const nav = navStore.get();
    if (nav.location.kind === 'search') navigate(nav.previous ?? { kind: 'view', view: 'inbox' });
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown' && showList) {
      e.preventDefault();
      setHint((h) => Math.min(suggestions.length - 1, h + 1));
    } else if (e.key === 'ArrowUp' && showList) {
      e.preventDefault();
      setHint((h) => Math.max(-1, h - 1));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const s = suggestions[hint];
      if (showList && s) apply(s);
      else submit(value);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      if (hint >= 0) setHint(-1);
      else if (value && location.kind !== 'search') setValue('');
      else {
        close();
        document.getElementById('conversation-list')?.focus();
      }
    }
  };

  if (!open) {
    return (
      <IconButton label="Search" shortcut="/" onClick={() => setOpen(true)}>
        <Search />
      </IconButton>
    );
  }

  return (
    <div className="searchbox" role="search">
      <Search className="searchbox__icon" aria-hidden="true" />
      <input
        ref={inputRef}
        className="searchbox__input"
        type="search"
        aria-label="Search mail"
        placeholder="Search mail"
        role="combobox"
        aria-expanded={showList}
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={hint >= 0 ? `${listId}-${hint}` : undefined}
        value={value}
        autoFocus={location.kind !== 'search'}
        spellCheck={false}
        autoComplete="off"
        onChange={(e) => {
          setValue(e.target.value);
          setHint(-1);
        }}
        onKeyDown={onKeyDown}
        onFocus={() => setFocused(true)}
        onBlur={() => {
          setFocused(false);
          if (!value && location.kind !== 'search') setTimeout(() => setOpen(false), 120);
        }}
      />
      <button type="button" className="searchbox__clear" aria-label="Close search" onClick={close}>
        <X />
      </button>
      {showList ? (
        <ul id={listId} role="listbox" aria-label="Search suggestions" className="searchbox__hints">
          {suggestions.map((s, i) => (
            <li
              key={`${s.kind}-${s.token}`}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={i === hint}
              className="searchbox__hint"
              onMouseDown={(e) => {
                e.preventDefault();
                apply(s);
              }}
            >
              <span className={s.kind === 'hint' ? 'searchbox__token' : 'searchbox__recent'}>
                {s.token}
              </span>
              <span className="searchbox__help">{s.help}</span>
            </li>
          ))}
          <li className="searchbox__footer" aria-hidden="true">
            <Kbd>↩</Kbd> search <Kbd>esc</Kbd> close
          </li>
        </ul>
      ) : null}
    </div>
  );
}
