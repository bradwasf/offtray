import type { AccountId, EmailAddress } from '@offtray/contracts';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { TriangleExclamationPoint, X } from 'lucide-react';
import {
  type ClipboardEvent,
  type KeyboardEvent,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from 'react';
import { call } from '../../api/client';
import { forEachListCache, qk } from '../../api/queries';
import { formatAddress, isValidAddress, parseRecipients } from '../../lib/address';
import { cx } from '../../lib/cx';

interface Props {
  /** Narrows suggestions to correspondents of the sending account. */
  accountId?: AccountId;
  label: string;
  value: EmailAddress[];
  onChange: (next: EmailAddress[]) => void;
  autoFocus?: boolean;
  trailing?: React.ReactNode;
}

export const SUGGEST_DEBOUNCE_MS = 160;

/**
 * Correspondents from the server (`suggestRecipients`), debounced. The typed
 * text goes only to the server's own route and is never logged or stored; the
 * result cache is short-lived. Falls back to addresses already in memory.
 */
function useSuggestions(text: string, accountId: AccountId | undefined, enabled: boolean) {
  const [debounced, setDebounced] = useState('');
  useEffect(() => {
    const t = setTimeout(() => setDebounced(text.trim().slice(0, 128)), SUGGEST_DEBOUNCE_MS);
    return () => clearTimeout(t);
  }, [text]);
  const q = useQuery({
    queryKey: qk.recipients(debounced, accountId ?? null),
    enabled: enabled && debounced.length > 0,
    queryFn: async ({ signal }) =>
      (await call('suggestRecipients', { query: { q: debounced, accountId, limit: 8 }, signal }))
        .items,
    staleTime: 30_000,
    gcTime: 60_000,
    retry: false,
    placeholderData: (prev) => prev,
  });
  return { items: q.data, failed: q.isError };
}

/** Known correspondents from cached lists: the fallback when the server can't suggest. Memory only. */
function useKnownAddresses(): EmailAddress[] {
  const qc = useQueryClient();
  return useMemo(() => {
    const seen = new Map<string, EmailAddress>();
    forEachListCache(qc, (_k, data) => {
      for (const p of data.pages)
        for (const c of p.items)
          for (const a of c.participants) seen.set(a.address.toLowerCase(), a);
      return undefined;
    });
    return [...seen.values()];
  }, [qc]);
}

export function RecipientField({ accountId, label, value, onChange, autoFocus, trailing }: Props) {
  const [text, setText] = useState('');
  const [hint, setHint] = useState(0);
  const [dismissed, setDismissed] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const id = useId();
  const known = useKnownAddresses();
  const remote = useSuggestions(text, accountId, !dismissed);

  const suggestions = useMemo(() => {
    const t = text.trim().toLowerCase();
    if (t.length < 1 || dismissed) return [];
    const taken = new Set(value.map((v) => v.address.toLowerCase()));
    const matches = (a: EmailAddress) =>
      a.address.toLowerCase().includes(t) || (a.name ?? '').toLowerCase().includes(t);
    const source = remote.failed || !remote.items ? known : remote.items;
    // Results for a previous prefix are filtered against what's typed now.
    return source.filter((a) => !taken.has(a.address.toLowerCase()) && matches(a)).slice(0, 6);
  }, [text, known, remote.items, remote.failed, value, dismissed]);

  useEffect(() => {
    if (hint >= suggestions.length && suggestions.length > 0) setHint(suggestions.length - 1);
  }, [hint, suggestions.length]);

  const commit = (raw: string) => {
    const parsed = parseRecipients(raw);
    if (parsed.length === 0) return;
    const existing = new Set(value.map((v) => v.address.toLowerCase()));
    onChange([...value, ...parsed.filter((p) => !existing.has(p.address.toLowerCase()))]);
    setText('');
    setHint(0);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (suggestions.length > 0 && e.key === 'Escape') {
      // Close the suggestions first; a second Escape reaches the composer.
      e.preventDefault();
      e.stopPropagation();
      setDismissed(true);
      return;
    }
    if (suggestions.length > 0 && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      setHint((h) =>
        e.key === 'ArrowDown' ? Math.min(suggestions.length - 1, h + 1) : Math.max(0, h - 1),
      );
      return;
    }
    if ((e.key === 'Enter' || e.key === 'Tab') && suggestions[hint] && text.trim()) {
      e.preventDefault();
      const s = suggestions[hint];
      if (s) {
        onChange([...value, s]);
        setText('');
      }
      return;
    }
    if (e.key === 'Enter' || e.key === ',' || e.key === ';') {
      if (text.trim()) {
        e.preventDefault();
        commit(text);
      }
    } else if (e.key === 'Backspace' && text === '' && value.length > 0) {
      e.preventDefault();
      const last = value[value.length - 1];
      onChange(value.slice(0, -1));
      if (last) setText(formatAddress(last));
    }
  };

  const onPaste = (e: ClipboardEvent<HTMLInputElement>) => {
    const data = e.clipboardData.getData('text');
    if (/[,;\n]/.test(data)) {
      e.preventDefault();
      commit(text + data);
    }
  };

  return (
    <div
      className="compose-field compose-field--recipients"
      onClick={() => inputRef.current?.focus()}
    >
      <label htmlFor={id} className="compose-field__label">
        {label}
      </label>
      <div className="chips">
        {value.map((a, i) => {
          const valid = isValidAddress(a.address);
          return (
            <span
              key={`${a.address}-${i}`}
              className={cx('rchip', !valid && 'is-invalid')}
              title={valid ? a.address : `“${a.address}” isn’t a valid address`}
            >
              {!valid ? <TriangleExclamationPoint aria-hidden="true" /> : null}
              <span className="rchip__text" dir="auto">
                {a.name || a.address}
              </span>
              {!valid ? <span className="ui-visually-hidden">(invalid address)</span> : null}
              <button
                type="button"
                className="rchip__remove"
                aria-label={`Remove ${a.name || a.address}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onChange(value.filter((_, j) => j !== i));
                }}
              >
                <X />
              </button>
            </span>
          );
        })}
        <input
          ref={inputRef}
          id={id}
          className="chips__input"
          value={text}
          autoFocus={autoFocus}
          autoComplete="off"
          spellCheck={false}
          role="combobox"
          aria-expanded={suggestions.length > 0}
          aria-controls={`${id}-list`}
          aria-activedescendant={suggestions[hint] ? `${id}-${hint}` : undefined}
          onChange={(e) => {
            setText(e.target.value);
            setHint(0);
            setDismissed(false);
          }}
          onKeyDown={onKeyDown}
          onPaste={onPaste}
          onBlur={() => commit(text)}
        />
      </div>
      {trailing}
      {suggestions.length > 0 ? (
        <ul
          id={`${id}-list`}
          role="listbox"
          aria-label={`${label} suggestions`}
          className="compose-suggest"
        >
          {suggestions.map((s, i) => (
            <li
              key={s.address.toLowerCase()}
              id={`${id}-${i}`}
              role="option"
              aria-selected={i === hint}
              className={cx('compose-suggest__item', i === hint && 'is-active')}
              onMouseDown={(e) => {
                e.preventDefault();
                onChange([...value, s]);
                setText('');
              }}
            >
              <span dir="auto">{s.name ?? s.address}</span>
              {s.name ? <span className="compose-suggest__addr">{s.address}</span> : null}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}
