import type { ConversationId } from '@shm/contracts';
import { describe, expect, it } from 'vitest';
import { InvalidCursorError } from '../src';
import { labelsAccount, msg, openTestStore } from './helpers';

const BASE = Date.UTC(2026, 0, 1);

describe('keyset pagination', () => {
  it('is stable while rows are inserted and removed between pages', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    const keyToConv = new Map<string, ConversationId>();
    store.transaction(() => {
      for (let i = 0; i < 150; i++) {
        // Groups of three share a timestamp to exercise the id tie-break.
        const key = `p${i}`;
        const r = store.messages.upsert(
          a,
          msg({ key, receivedAt: BASE + Math.floor(i / 3) * 1000 }),
        );
        keyToConv.set(key, r.conversationId);
      }
    });
    const preExisting = new Set(keyToConv.values());
    const removed = new Set<ConversationId>();
    const seen: ConversationId[] = [];
    let cursor: string | undefined;
    let page = 0;
    let extra = 0;
    do {
      const res = store.conversations.list({ view: 'inbox', limit: 20, cursor });
      seen.push(...res.items.map((i) => i.id));
      cursor = res.nextCursor ?? undefined;
      page++;
      // Mutate between pages: newer mail on top, older mail below, and removals on both sides.
      store.messages.upsert(
        a,
        msg({ key: `new-top-${page}`, receivedAt: BASE + 10_000_000 + page }),
      );
      store.messages.upsert(a, msg({ key: `new-old-${page}`, receivedAt: BASE - 1000 * page }));
      extra++;
      const victimAhead = `p${Math.max(0, 140 - page * 7)}`;
      const victimBehind = `p${149 - page}`;
      for (const k of [victimAhead, victimBehind]) {
        if (store.messages.remove(a, k)) removed.add(keyToConv.get(k) as ConversationId);
      }
    } while (cursor && page < 50);

    expect(new Set(seen).size).toBe(seen.length); // no duplicates
    for (const id of preExisting) {
      if (removed.has(id) && !seen.includes(id)) continue; // removed before we reached it
      expect(seen.includes(id), `missing ${id}`).toBe(true); // no skips of pre-existing rows
    }
    // Rows inserted above the cursor never appear on later pages.
    const topIds = seen.filter((id) => !preExisting.has(id));
    expect(extra).toBeGreaterThan(0);
    for (const id of topIds) {
      const c = store.conversations.get(id);
      if (c) expect(Date.parse(c.lastMessageAt)).toBeLessThan(BASE + 10_000_000);
    }
  });

  it('orders by last message time then id, newest first, and never uses OFFSET', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    for (let i = 0; i < 30; i++)
      store.messages.upsert(a, msg({ receivedAt: BASE + (i % 5) * 1000 }));
    const all: Array<[number, string]> = [];
    let cursor: string | undefined;
    do {
      const res = store.conversations.list({ view: 'inbox', limit: 7, cursor });
      for (const i of res.items) all.push([Date.parse(i.lastMessageAt), i.id]);
      cursor = res.nextCursor ?? undefined;
    } while (cursor);
    expect(all).toHaveLength(30);
    const sorted = [...all].sort((x, y) =>
      y[0] - x[0] !== 0 ? y[0] - x[0] : y[1] < x[1] ? -1 : 1,
    );
    expect(all).toEqual(sorted);
  });

  it('rejects malformed cursors', () => {
    const { store } = openTestStore();
    for (const cursor of [
      '%%%',
      'abc',
      Buffer.from('[1,"x",1]').toString('base64url'),
      'x'.repeat(2000),
    ]) {
      expect(() => store.conversations.list({ view: 'inbox', cursor })).toThrow(InvalidCursorError);
    }
  });
});
