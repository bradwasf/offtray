import { describe, expect, it } from 'vitest';
import { parseSearchQuery } from '../src';
import { int, mulberry32, pick } from './helpers/random';

describe('parseSearchQuery', () => {
  it('parses free text, phrases and every supported filter', () => {
    const r = parseSearchQuery(
      'budget "quarterly report" from:ann@example.com to:"Team Lead" subject:Plans has:attachment is:unread is:starred in:done after:2026-01-01 before:2026-02-01',
      { timezone: 'Europe/Berlin' },
    );
    expect(r.filter).toEqual({
      text: ['budget', 'quarterly report'],
      from: ['ann@example.com'],
      to: ['Team Lead'],
      subject: ['Plans'],
      hasAttachment: true,
      unread: true,
      starred: true,
      placement: 'archive',
      after: Date.UTC(2025, 11, 31, 23, 0),
      before: Date.UTC(2026, 0, 31, 23, 0),
    });
    expect(r.interpreted.text).toBe('budget "quarterly report"');
    expect(r.interpreted.filters).toEqual([
      { key: 'from', value: 'ann@example.com' },
      { key: 'to', value: 'Team Lead' },
      { key: 'subject', value: 'Plans' },
      { key: 'has', value: 'attachment' },
      { key: 'is', value: 'unread' },
      { key: 'is', value: 'starred' },
      { key: 'in', value: 'archive' },
      { key: 'after', value: '2026-01-01' },
      { key: 'before', value: '2026-02-01' },
    ]);
    expect(r.interpreted.warnings).toEqual([]);
  });

  it('maps spam to junk and accepts case-insensitive keys', () => {
    expect(parseSearchQuery('IN:Spam IS:READ').filter).toMatchObject({
      placement: 'junk',
      unread: false,
    });
    for (const p of ['inbox', 'archive', 'sent', 'drafts', 'trash', 'junk']) {
      expect(parseSearchQuery(`in:${p}`).filter.placement).toBe(p);
    }
  });

  it('interprets dates in the supplied timezone, across DST', () => {
    expect(
      parseSearchQuery('after:2026-03-08', { timezone: 'America/New_York' }).filter.after,
    ).toBe(Date.UTC(2026, 2, 8, 5));
    expect(
      parseSearchQuery('after:2026-03-09', { timezone: 'America/New_York' }).filter.after,
    ).toBe(Date.UTC(2026, 2, 9, 4));
    expect(parseSearchQuery('before:2026-01-01').filter.before).toBe(Date.UTC(2026, 0, 1));
  });

  it('turns unknown filters into text with a warning', () => {
    const r = parseSearchQuery('label:work https://example.com/x');
    expect(r.filter.text).toEqual(['label:work', 'https://example.com/x']);
    expect(r.interpreted.warnings).toEqual(['Unknown filter "label:" was searched as text']);
  });

  it('ignores malformed values of known filters with warnings', () => {
    const r = parseSearchQuery(
      'is:banana in:nowhere has:pdf after:2026-02-30 before:yesterday from: x',
    );
    expect(r.filter).toMatchObject({
      unread: null,
      starred: null,
      placement: null,
      hasAttachment: null,
      after: null,
      before: null,
      from: [],
    });
    expect(r.filter.text).toEqual(['x']);
    expect(r.interpreted.warnings).toHaveLength(6);
  });

  it('ignores negated terms instead of searching the opposite', () => {
    const r = parseSearchQuery('report -draft');
    expect(r.filter.text).toEqual(['report']);
    expect(r.interpreted.warnings[0]).toContain('not supported');
  });

  it('warns about conflicts and impossible ranges', () => {
    const r = parseSearchQuery(
      'is:read is:unread in:inbox in:trash after:2026-05-01 before:2026-04-01',
    );
    expect(r.filter.unread).toBe(true);
    expect(r.filter.placement).toBe('trash');
    expect(r.interpreted.warnings).toHaveLength(3);
  });

  it('handles unclosed quotes', () => {
    const r = parseSearchQuery('hello "unfinished phrase');
    expect(r.filter.text).toEqual(['hello', 'unfinished phrase']);
    expect(r.interpreted.warnings).toHaveLength(1);
    expect(parseSearchQuery('from:"Ann').filter.from).toEqual(['Ann']);
  });

  it('bounds query length, term count and term length', () => {
    const long = parseSearchQuery('a'.repeat(5_000));
    expect(long.filter.text[0]!.length).toBe(128);
    expect(long.interpreted.warnings[0]).toContain('512');
    const many = parseSearchQuery(Array.from({ length: 100 }, (_, i) => `t${i}`).join(' '));
    expect(many.filter.text).toHaveLength(32);
  });

  it('falls back to UTC for an invalid timezone', () => {
    const r = parseSearchQuery('after:2026-01-01', { timezone: 'Mars/Olympus' });
    expect(r.filter.after).toBe(Date.UTC(2026, 0, 1));
    expect(r.interpreted.warnings).toHaveLength(1);
  });

  it('never throws on arbitrary input (seeded fuzz)', () => {
    const random = mulberry32(99);
    const alphabet = [
      'a',
      ' ',
      '"',
      ':',
      'from',
      'in',
      'is',
      'after',
      '-',
      '\u0000',
      '\n',
      '\u202e',
      '\u{1f600}',
      '2026-01-01',
      'has',
      '\\',
      "'",
      '(',
      ')',
      'OR',
    ];
    for (let i = 0; i < 2_000; i += 1) {
      let q = '';
      for (let k = 0; k < int(random, 60); k += 1) q += pick(random, alphabet);
      const r = parseSearchQuery(q, { timezone: 'Australia/Lord_Howe' });
      expect(Array.isArray(r.filter.text)).toBe(true);
      // eslint-disable-next-line no-control-regex -- asserting control characters are gone
      for (const t of r.filter.text) expect(t).not.toMatch(/[\u0000-\u001f]/);
    }
    expect(() => parseSearchQuery(undefined)).not.toThrow();
    expect(parseSearchQuery(42).interpreted.warnings).toHaveLength(1);
  });
});
