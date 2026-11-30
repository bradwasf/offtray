import PostalMime from 'postal-mime';
import { beforeAll, describe, expect, it } from 'vitest';
import { createDataset, DAY, type SyntheticDataset, type SyntheticMessage } from '../src';

const NOW = Date.UTC(2026, 10, 30, 14, 0, 0);
const LARGE = 256 * 1024;
const datasets: Record<'personal' | 'work', SyntheticDataset> = {} as never;

beforeAll(async () => {
  datasets.personal = await createDataset({
    dataset: 'demo',
    persona: 'personal',
    now: NOW,
    largeAttachmentBytes: LARGE,
  });
  datasets.work = await createDataset({
    dataset: 'demo',
    persona: 'work',
    now: NOW,
    largeAttachmentBytes: LARGE,
  });
});

const all = (p: 'personal' | 'work') => [...datasets[p].messages()];
const threads = (msgs: SyntheticMessage[]) => {
  const map = new Map<string, SyntheticMessage[]>();
  for (const m of msgs) map.set(m.threadId, [...(map.get(m.threadId) ?? []), m]);
  return map;
};

describe.each(['personal', 'work'] as const)('demo inbox: %s', (persona) => {
  it('has 60 to 90 conversations spread over about three weeks, several from today and yesterday', () => {
    const msgs = all(persona);
    const t = threads(msgs);
    expect(t.size).toBeGreaterThanOrEqual(60);
    expect(t.size).toBeLessThanOrEqual(90);
    for (const m of msgs) {
      expect(m.receivedAt).toBeLessThanOrEqual(NOW);
      expect(NOW - m.receivedAt).toBeLessThanOrEqual(22 * DAY);
    }
    expect(msgs.filter((m) => NOW - m.receivedAt < DAY).length).toBeGreaterThanOrEqual(4);
    expect(
      msgs.filter((m) => NOW - m.receivedAt >= DAY && NOW - m.receivedAt < 2 * DAY).length,
    ).toBeGreaterThanOrEqual(4);
  });

  it('has a realistic mix of locations, flags and drafts', () => {
    const msgs = all(persona);
    const at = (l: string) => msgs.filter((m) => m.placement.location === l);
    const unreadInbox = at('inbox').filter((m) => !m.flags.seen).length;
    expect(unreadInbox).toBeGreaterThanOrEqual(8);
    expect(unreadInbox).toBeLessThanOrEqual(12);
    expect(at('archive').length).toBeGreaterThan(10);
    expect(at('sent').length).toBeGreaterThanOrEqual(5);
    expect(at('drafts').length).toBeGreaterThanOrEqual(2);
    expect(at('junk').length).toBeGreaterThanOrEqual(2);
    expect(at('trash').length).toBeGreaterThanOrEqual(1);
    expect(msgs.filter((m) => m.flags.flagged).length).toBeGreaterThanOrEqual(2);
    for (const d of at('drafts')) expect(d.flags.draft).toBe(true);
    const labelled = msgs.filter((m) => m.placement.labels.length > 0);
    expect(new Set(labelled.flatMap((m) => m.placement.labels)).size).toBeGreaterThanOrEqual(3);
    expect(datasets[persona].mailboxes.some((m) => m.path.length > 1)).toBe(true);
  });

  it('has correct Message-ID / In-Reply-To / References chains and unique ids', () => {
    const msgs = all(persona);
    const ids = msgs.map((m) => m.headers.messageId);
    expect(new Set(ids).size).toBe(ids.length);
    const known = new Set(ids);
    for (const [, thread] of threads(msgs)) {
      const ordered = [...thread].sort(
        (a, b) => Number(a.id.split('-').at(-1)) - Number(b.id.split('-').at(-1)),
      );
      ordered.forEach((m, i) => {
        if (i === 0) {
          expect(m.headers.inReplyTo).toBeNull();
          return;
        }
        const prev = ordered[i - 1] as SyntheticMessage;
        expect(m.headers.inReplyTo).toBe(prev.headers.messageId);
        expect(m.headers.references.at(-1)).toBe(prev.headers.messageId);
        for (const r of m.headers.references) expect(known.has(r)).toBe(true);
        expect(m.headers.date ?? 0).toBeGreaterThanOrEqual(prev.headers.date ?? 0);
      });
    }
  });

  it('raw bytes agree with the reported metadata', async () => {
    for (const m of all(persona)) {
      const raw = m.raw();
      expect(raw.length).toBe(m.sizeBytes);
      if (m.tags.includes('large-attachment')) continue;
      const parsed = await PostalMime.parse(raw);
      expect(parsed.messageId).toBe(m.headers.messageId);
      expect(parsed.subject ?? '').toBe(m.headers.subject);
      expect(parsed.from && 'address' in parsed.from ? parsed.from.address : null).toBe(
        m.headers.from[0]?.address,
      );
      expect((parsed.to ?? []).map((a) => ('address' in a ? a.address : ''))).toEqual(
        m.headers.to.map((a) => a.address),
      );
      expect(Date.parse(parsed.date ?? '')).toBe(m.headers.date);
      expect(parsed.inReplyTo ?? null).toBe(m.headers.inReplyTo);
    }
  });

  it('contains newsletters with remote images and a tracking pixel, a security alert and calendar mail', async () => {
    const msgs = all(persona);
    const newsletter = msgs.find((m) => m.tags.includes('tracking-pixel'));
    expect(newsletter).toBeDefined();
    const html = (await PostalMime.parse(newsletter?.raw() ?? new Uint8Array())).html ?? '';
    expect((html.match(/<img src="https:\/\//g) ?? []).length).toBeGreaterThanOrEqual(3);
    expect(html).toMatch(/<img src="https:\/\/[^"]+\.gif" width="1" height="1"/);
    expect(msgs.some((m) => m.tags.includes('security-alert'))).toBe(true);
    expect(msgs.filter((m) => m.tags.includes('calendar')).length).toBeGreaterThanOrEqual(1);
  });

  it('has attachments of every kind with valid file bytes and an inline CID image', async () => {
    const seen = new Set<string>();
    let inline = false;
    for (const m of all(persona)) {
      if (m.tags.includes('large-attachment')) continue;
      const parsed = await PostalMime.parse(m.raw(), { attachmentEncoding: 'arraybuffer' });
      for (const a of parsed.attachments) {
        const bytes = new Uint8Array(a.content as ArrayBuffer);
        if (a.mimeType === 'application/pdf') {
          expect(Buffer.from(bytes.slice(0, 5)).toString()).toBe('%PDF-');
          expect(Buffer.from(bytes).toString('latin1').trimEnd().endsWith('%%EOF')).toBe(true);
        }
        if (a.mimeType === 'image/png')
          expect([...bytes.slice(0, 4)]).toEqual([0x89, 0x50, 0x4e, 0x47]);
        if (a.mimeType === 'application/zip')
          expect(Buffer.from(bytes).readUInt32LE(bytes.length - 22)).toBe(0x06054b50);
        seen.add(a.mimeType);
        if (a.contentId && parsed.html?.includes(`cid:${a.contentId.replace(/[<>]/g, '')}`))
          inline = true;
      }
    }
    for (const t of ['application/pdf', 'image/png', 'text/csv', 'application/zip'])
      expect(seen).toContain(t);
    expect(inline).toBe(true);
  });

  it('writes in a professional, placeholder-free tone', async () => {
    for (const m of all(persona)) {
      if (m.tags.includes('large-attachment')) continue;
      const text = (await PostalMime.parse(m.raw())).text ?? '';
      expect(text).not.toMatch(/lorem ipsum|placeholder|\bTODO\b|FIXME|\bfoo\b|asdf|xxx/i);
      expect(text).not.toMatch(/\p{Extended_Pictographic}/u);
      expect(m.headers.subject).not.toMatch(/\p{Extended_Pictographic}/u);
    }
  });
});

describe('demo inbox: cross-persona requirements', () => {
  it('uses a different owner and different mail per persona', () => {
    expect(datasets.personal.owner.address).not.toBe(datasets.work.owner.address);
    const p = new Set(all('personal').map((m) => m.headers.subject));
    const shared = all('work').filter((m) => p.has(m.headers.subject));
    expect(shared.length).toBeLessThan(3);
  });

  it('includes a long multi-participant thread', () => {
    const longest = [...threads(all('work')).values()].sort((a, b) => b.length - a.length)[0] ?? [];
    expect(longest.length).toBeGreaterThanOrEqual(12);
    const senders = new Set(longest.map((m) => m.headers.from[0]?.address));
    expect(senders.size).toBeGreaterThanOrEqual(4);
  });

  it('includes code-review notifications, long sender names, long subjects, accents, CJK and right-to-left text', async () => {
    const msgs = [...all('personal'), ...all('work')];
    expect(msgs.filter((m) => m.tags.includes('code-review')).length).toBeGreaterThanOrEqual(10);
    expect(msgs.some((m) => (m.headers.from[0]?.name ?? '').length > 50)).toBe(true);
    expect(msgs.some((m) => m.headers.subject.length > 150)).toBe(true);
    const texts = await Promise.all(
      msgs
        .filter((m) => !m.tags.includes('large-attachment'))
        .map(async (m) => (await PostalMime.parse(m.raw())).text ?? ''),
    );
    const joined = texts.join('\n');
    expect(joined).toMatch(/[éèàçêô]/);
    expect(joined).toMatch(/[぀-ヿ一-鿿]/);
    expect(joined).toMatch(/[؀-ۿ]/);
    const rtl = msgs.find((m) => m.tags.includes('rtl'));
    expect((await PostalMime.parse(rtl?.raw() ?? new Uint8Array())).html).toContain('dir="rtl"');
  });

  it('represents the very large attachment honestly and builds it on demand', async () => {
    const large = all('work').find((m) => m.tags.includes('large-attachment'));
    expect(large).toBeDefined();
    expect(large?.sizeBytes).toBeGreaterThan(LARGE);
    const raw = large?.raw() ?? new Uint8Array();
    expect(raw.length).toBe(large?.sizeBytes);
    const parsed = await PostalMime.parse(raw, { attachmentEncoding: 'arraybuffer' });
    const zip = new Uint8Array(parsed.attachments[0]?.content as ArrayBuffer);
    expect(zip.length).toBe(LARGE);
    expect(Buffer.from(zip).readUInt32LE(zip.length - 22)).toBe(0x06054b50);
    const full = await createDataset({ dataset: 'demo', persona: 'work', now: NOW });
    const meta = [...full.messages()].find((m) => m.tags.includes('large-attachment'));
    expect(meta?.sizeBytes).toBeGreaterThan(24 * 1024 * 1024);
  });
});
