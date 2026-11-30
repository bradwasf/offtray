import { describe, expect, it } from 'vitest';
import { chordOf, createMatcher, isEditableTarget, type KeyLike } from '../src/lib/keyboard';

const key = (
  k: string,
  target: EventTarget | null = document.body,
  mods: Partial<KeyLike> = {},
): KeyLike => ({
  key: k,
  metaKey: false,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  target,
  ...mods,
});

const bindings = [
  { command: 'done', keys: ['e'] },
  { command: 'palette', keys: ['mod+k'], allowInEditable: true },
  { command: 'goInbox', keys: ['g i'] },
  { command: 'unreadFilter', keys: ['shift+u'] },
  { command: 'shortcuts', keys: ['?'] },
] as const;

describe('shortcut dispatcher', () => {
  const m = () => createMatcher(bindings, { apple: true });

  it('fires single keys outside editable controls', () => {
    expect(m().match(key('e'))).toBe('done');
    expect(m().match(key('?', document.body, { shiftKey: true }))).toBe('shortcuts');
    expect(m().match(key('U', document.body, { shiftKey: true }))).toBe('unreadFilter');
  });

  it('never fires single keys while typing', () => {
    const input = document.createElement('input');
    const textarea = document.createElement('textarea');
    const editable = document.createElement('div');
    editable.setAttribute('contenteditable', 'true');
    document.body.append(input, textarea, editable);
    for (const t of [input, textarea, editable]) expect(m().match(key('e', t))).toBeNull();
    const checkbox = document.createElement('input');
    checkbox.type = 'checkbox';
    expect(isEditableTarget(checkbox)).toBe(false);
    expect(isEditableTarget(input)).toBe(true);
  });

  it('lets explicitly allowed chords through in inputs', () => {
    const input = document.createElement('input');
    expect(m().match(key('k', input, { metaKey: true }))).toBe('palette');
    // Ctrl is not the mod key on Apple platforms.
    expect(m().match(key('k', input, { ctrlKey: true }))).toBeNull();
  });

  it('handles two-key sequences within the timeout only', () => {
    const matcher = m();
    expect(matcher.match(key('g'), 1000)).toBeNull();
    expect(matcher.pending()).toBe('g');
    expect(matcher.match(key('i'), 1500)).toBe('goInbox');
    expect(matcher.match(key('g'), 5000)).toBeNull();
    expect(matcher.match(key('i'), 9000)).toBeNull();
  });

  it('ignores IME composition, modifier-only presses and handled events', () => {
    expect(m().match(key('e', document.body, { isComposing: true }))).toBeNull();
    expect(m().match(key('Shift', document.body, { shiftKey: true }))).toBeNull();
    expect(m().match(key('e', document.body, { defaultPrevented: true }))).toBeNull();
  });

  it('refuses to bind OS/browser-critical chords', () => {
    for (const k of [
      'mod+w',
      'mod+q',
      'mod+t',
      'mod+r',
      'mod+c',
      'mod+v',
      'mod+f',
      'mod+n',
      'mod+l',
    ]) {
      expect(() => createMatcher([{ command: 'x', keys: [k] }])).toThrow(/reserved/);
    }
  });

  it('spells chords consistently', () => {
    expect(chordOf(key('K', null, { metaKey: true, shiftKey: true }), true)).toBe('mod+shift+k');
    expect(chordOf(key('#', null, { shiftKey: true }), true)).toBe('#');
    expect(chordOf(key('Enter', null, { ctrlKey: true }), false)).toBe('mod+enter');
  });
});
