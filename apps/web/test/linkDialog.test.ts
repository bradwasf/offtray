import { afterEach, describe, expect, it } from 'vitest';
import { openLink } from '../src/features/reader/LinkDialog';
import { closeCompose, uiStore } from '../src/state/app';
import { dismissToast, toastStore } from '../src/state/toasts';

afterEach(() => {
  closeCompose();
  for (const t of toastStore.get()) dismissToast(t.id);
});

describe('openLink', () => {
  it('opens compose for a mailto link', () => {
    openLink('mailto:ada%40example.com?subject=Hello', 'write to Ada');
    const compose = uiStore.get().compose;
    expect(compose?.kind).toBe('new');
    expect(compose?.to?.map((a) => a.address)).toEqual(['ada@example.com']);
    expect(compose?.subject).toBe('Hello');
    expect(toastStore.get()).toEqual([]);
  });

  it('does not throw on a malformed percent escape in a mailto link', () => {
    expect(() => openLink('mailto:ada%ZZ@example.com', 'write to Ada')).not.toThrow();
    expect(uiStore.get().compose).toBeNull();
    const toasts = toastStore.get();
    expect(toasts).toHaveLength(1);
    expect(toasts[0]?.tone).toBe('danger');
  });
});
