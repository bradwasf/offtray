import { describe, expect, it } from 'vitest';
import { isValidAddress, parseRecipients, shortName } from '../src/lib/address';
import { backoffDelay } from '../src/api/events';
import { dateGroup, formatListTime } from '../src/lib/time';
import { safeExternalUrl } from '../src/lib/shell';
import type { Draft } from '@offtray/contracts';
import { mentionsAttachment, sameContent, saveStatus } from '../src/features/compose/draftSync';
import { senderLine } from '../src/features/list/ConversationRow';
import { fuzzyScore } from '../src/features/overlays/CommandPalette';

describe('list time formatting', () => {
  const now = new Date('2026-03-04T15:00:00.000Z');
  const f = (iso: string) => formatListTime(iso, now, 'UTC');
  it('uses a compact relative scale', () => {
    expect(f('2026-03-04T14:59:30.000Z')).toBe('now');
    expect(f('2026-03-04T14:48:00.000Z')).toBe('12m');
    expect(f('2026-03-04T09:41:00.000Z')).toMatch(/9:41/);
    expect(f('2026-03-03T20:00:00.000Z')).toBe('Yesterday');
    expect(f('2026-02-28T20:00:00.000Z')).toMatch(/Sat/);
    expect(f('2026-01-20T20:00:00.000Z')).toMatch(/Jan/);
    expect(f('2025-12-20T20:00:00.000Z')).toMatch(/25/);
  });
  it('groups by calendar day in the owner’s timezone', () => {
    // 23:30 UTC on 3 March is already 4 March in Tokyo.
    const evening = new Date('2026-03-04T10:00:00.000Z'); // 19:00 in Tokyo
    expect(dateGroup('2026-03-03T23:30:00.000Z', evening, 'Asia/Tokyo').key).toBe('today');
    expect(dateGroup('2026-03-03T23:30:00.000Z', evening, 'UTC').key).toBe('yesterday');
  });
});

describe('addresses', () => {
  it('parses pasted recipient lists', () => {
    expect(
      parseRecipients('"Rivera, Alex" <alex@example.com>, bo@example.org; cy@example.net'),
    ).toEqual([
      { name: 'Rivera, Alex', address: 'alex@example.com' },
      { name: null, address: 'bo@example.org' },
      { name: null, address: 'cy@example.net' },
    ]);
  });
  it('validates addresses pragmatically', () => {
    expect(isValidAddress('a@example.com')).toBe(true);
    expect(isValidAddress('ñandú@exämple.test')).toBe(true);
    expect(isValidAddress('no-at-sign')).toBe(false);
    expect(isValidAddress('a@b')).toBe(false);
    expect(isValidAddress('a b@example.com')).toBe(false);
  });
  it('short names skip honorifics and fall back to the local part', () => {
    expect(shortName({ name: 'Dr. Konstantinos P.', address: 'k@x.example' })).toBe('Konstantinos');
    expect(shortName({ name: null, address: 'devon@example.com' })).toBe('devon');
  });
  it('sender line uses "me" for own addresses', () => {
    const self = new Set(['me@example.com']);
    expect(
      senderLine(
        [
          { name: 'Maya Chen', address: 'm@example.com' },
          { name: 'Me', address: 'me@example.com' },
        ],
        self,
      ),
    ).toBe('Maya, me');
  });
});

describe('links', () => {
  it('accepts only absolute http(s) and mailto URLs', () => {
    expect(safeExternalUrl('https://example.com/x')?.href).toBe('https://example.com/x');
    expect(safeExternalUrl('mailto:a@example.com')?.protocol).toBe('mailto:');
    for (const bad of [
      'javascript:alert(1)',
      ' JAVASCRIPT:alert(1)',
      'data:text/html,x',
      'file:///etc/passwd',
      '/relative',
      'vbscript:x',
      'https://',
    ]) {
      expect(safeExternalUrl(bad), bad).toBeNull();
    }
  });
});

describe('composer helpers', () => {
  it('notices a promised attachment in the new text only', () => {
    expect(mentionsAttachment('Please see the attached report.')).toBe(true);
    expect(mentionsAttachment('Thanks!\n\nOn Tue, Maya wrote:\n> I attached the deck')).toBe(false);
    expect(mentionsAttachment('Lunch tomorrow?')).toBe(false);
  });
  it('compares draft content structurally', () => {
    const a = {
      identityId: 'i' as never,
      to: [],
      cc: [],
      bcc: [],
      subject: 's',
      bodyText: 'b',
      bodyHtml: null,
    };
    expect(sameContent(a, { ...a })).toBe(true);
    expect(sameContent(a, { ...a, to: [{ name: null, address: 'x@example.com' }] })).toBe(false);
  });
});

describe('reconnect backoff', () => {
  it('grows exponentially with jitter and caps at 30 s', () => {
    expect(backoffDelay(1, () => 0)).toBe(500);
    expect(backoffDelay(1, () => 1)).toBe(1000);
    expect(backoffDelay(4, () => 1)).toBe(8000);
    expect(backoffDelay(20, () => 1)).toBe(30000);
  });
});

describe('palette matching', () => {
  it('prefers substrings and word starts', () => {
    expect(fuzzyScore('done', 'Mark done')).toBeGreaterThan(
      fuzzyScore('done', 'Go to Drafts on email'),
    );
    expect(fuzzyScore('gti', 'Go to Inbox')).toBeGreaterThan(0);
    expect(fuzzyScore('zzz', 'Go to Inbox')).toBe(-1);
  });
});

describe('composer save status (ADR 0019)', () => {
  const draft = (syncState: Draft['syncState'], syncConflict = false) => ({
    syncState,
    syncConflict,
  });
  const text = (...args: Parameters<typeof saveStatus>) => saveStatus(...args).text;
  it('reports saving to this server before the provider state', () => {
    expect(text({ kind: 'saving' }, false, draft('synced'), 'gmail')).toBe('Saving…');
    expect(text({ kind: 'error', retryAt: 0 }, false, draft('synced'), 'gmail')).toBe(
      'Not saved yet · retrying',
    );
    expect(text({ kind: 'saved', at: 0 }, true, draft('synced'), 'gmail')).toBe('Editing');
  });
  it('names each provider state', () => {
    const saved = { kind: 'saved', at: 0 } as const;
    expect(text(saved, false, draft('local'), 'imap-smtp')).toBe('Draft saved on this server');
    expect(text(saved, false, draft('syncing'), 'gmail')).toBe('Saving…');
    expect(text(saved, false, draft('synced'), 'gmail')).toBe('Saved to Gmail');
    expect(text(saved, false, draft('synced'), 'imap-smtp')).toBe('Saved to the mail server');
    expect(text(saved, false, draft('error'), 'gmail')).toBe(
      'Couldn’t save to provider (retrying)',
    );
    expect(text(saved, false, draft('synced', true), 'gmail')).toBe('Conflict: kept both versions');
    expect(saveStatus(saved, false, draft('error'), 'gmail').tone).toBe('warning');
    expect(saveStatus(saved, false, draft('syncing'), 'gmail').tone).toBe('busy');
  });
});
