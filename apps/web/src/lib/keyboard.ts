/**
 * Keyboard shortcut matching. Pure functions so the rules (never fire while
 * typing, never hijack OS/browser-critical chords) are unit-testable.
 *
 * Key syntax: "e", "shift+u", "mod+k" (Cmd on Apple platforms, Ctrl
 * elsewhere), "#", "?", "arrowdown", "enter", "escape", and two-key
 * sequences such as "g i".
 */

export interface KeyLike {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  isComposing?: boolean;
  defaultPrevented?: boolean;
  repeat?: boolean;
  target: EventTarget | null;
}

export interface ShortcutBinding<C extends string = string> {
  command: C;
  keys: readonly string[];
  /** Also fire while focus is in an editable control (only for mod-chords like mod+k). */
  allowInEditable?: boolean;
}

const TEXT_INPUT_TYPES = new Set([
  'text',
  'search',
  'email',
  'url',
  'tel',
  'password',
  'number',
  'date',
  'datetime-local',
  'time',
  'month',
  'week',
  '',
]);

/** True when the event target accepts text input (input, textarea, select, contenteditable, textbox roles). */
export function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || typeof (target as Element).closest !== 'function') return false;
  const el = target as HTMLElement;
  if (el.isContentEditable) return true;
  const tag = el.tagName;
  if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
  if (tag === 'INPUT')
    return TEXT_INPUT_TYPES.has(((el as HTMLInputElement).type || '').toLowerCase());
  return el.closest('[contenteditable="true"],[role="textbox"],[role="combobox"]') !== null;
}

/**
 * Chords this app must never take over because the OS or browser owns them
 * (window, tab, clipboard, find, reload, quit, zoom, history).
 */
const RESERVED_MOD_KEYS = new Set([
  'n',
  't',
  'w',
  'q',
  'r',
  'l',
  'f',
  'c',
  'v',
  'x',
  'p',
  's',
  'h',
  'm',
  '+',
  '-',
  '=',
  '0',
  '[',
  ']',
  'tab',
]);

export const isApplePlatform = (): boolean =>
  typeof navigator !== 'undefined' &&
  /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent);

export function chordOf(e: KeyLike, apple = isApplePlatform()): string {
  const key = e.key.length === 1 ? e.key.toLowerCase() : e.key.toLowerCase();
  const mod = apple ? e.metaKey : e.ctrlKey;
  const parts: string[] = [];
  if (mod) parts.push('mod');
  if (e.altKey) parts.push('alt');
  // Shift is implicit in symbols such as "?" or "#"; only spell it for letters and named keys.
  if (e.shiftKey && (/^[a-z]$/.test(key) || key.length > 1)) parts.push('shift');
  parts.push(key === ' ' ? 'space' : key);
  return parts.join('+');
}

export function isReservedChord(chord: string): boolean {
  if (!chord.startsWith('mod+')) return false;
  const rest = chord.slice(4);
  if (rest.startsWith('shift+') || rest.startsWith('alt+')) return false;
  return RESERVED_MOD_KEYS.has(rest);
}

export interface Matcher<C extends string> {
  /** Returns the command to run, or null. Keeps sequence state between calls. */
  match: (e: KeyLike, now?: number) => C | null;
  /** The first key of a pending two-key sequence, for a hint UI. */
  pending: () => string | null;
}

export function createMatcher<C extends string>(
  bindings: readonly ShortcutBinding<C>[],
  opts: { apple?: boolean; sequenceTimeoutMs?: number } = {},
): Matcher<C> {
  const apple = opts.apple ?? isApplePlatform();
  const timeout = opts.sequenceTimeoutMs ?? 1200;
  let prefix: { key: string; at: number } | null = null;

  const singles = new Map<string, ShortcutBinding<C>>();
  const sequences = new Map<string, ShortcutBinding<C>>();
  for (const b of bindings) {
    for (const k of b.keys) {
      if (isReservedChord(k)) throw new Error(`shortcut ${k} is reserved by the OS/browser`);
      (k.includes(' ') ? sequences : singles).set(k, b);
    }
  }
  const prefixes = new Set([...sequences.keys()].map((k) => k.split(' ')[0]));

  return {
    pending: () => prefix?.key ?? null,
    match: (e, now = Date.now()) => {
      if (e.defaultPrevented || e.isComposing) return null;
      if (['shift', 'meta', 'control', 'alt', 'capslock'].includes(e.key.toLowerCase()))
        return null;
      const chord = chordOf(e, apple);
      const editable = isEditableTarget(e.target);

      if (prefix && now - prefix.at <= timeout && !editable) {
        const seq = sequences.get(`${prefix.key} ${chord}`);
        prefix = null;
        if (seq) return seq.command;
      }
      prefix = null;

      const single = singles.get(chord);
      if (editable) {
        return single?.allowInEditable ? single.command : null;
      }
      if (single) return single.command;
      if (prefixes.has(chord)) {
        prefix = { key: chord, at: now };
      }
      return null;
    },
  };
}

/** Human label for a key spec, e.g. "mod+k" -> ["⌘", "K"]. */
export function keyLabel(spec: string, apple = isApplePlatform()): string[] {
  return spec.split(/[ +]/).map((part) => {
    switch (part) {
      case 'mod':
        return apple ? '⌘' : 'Ctrl';
      case 'shift':
        return apple ? '⇧' : 'Shift';
      case 'alt':
        return apple ? '⌥' : 'Alt';
      case 'enter':
        return '↩';
      case 'escape':
        return 'Esc';
      case 'arrowdown':
        return '↓';
      case 'arrowup':
        return '↑';
      case 'backspace':
        return '⌫';
      case 'delete':
        return 'Del';
      case 'space':
        return 'Space';
      default:
        return part.length === 1 ? part.toUpperCase() : part;
    }
  });
}
