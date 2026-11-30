/**
 * The fabricated-data rule, enforced: every address and host in every piece
 * of generated mail must be on a reserved domain.
 */
import PostalMime from 'postal-mime';
import { describe, expect, it } from 'vitest';
import {
  allFixtures,
  createDataset,
  findUnreservedDomains,
  isReservedDomain,
  liveDemoMessage,
  PERSONAS,
} from '../src';
import { buildConformanceFixture } from '../src/conformance';

const NOW = Date.UTC(2026, 10, 30, 14, 0, 0);

/**
 * XML namespace names are identifiers, never dereferenced; SVG requires this
 * one to be a valid document. It is the only non-reserved host allowed.
 */
const NAMESPACE_ALLOWLIST = new Set(['www.w3.org']);

async function unreserved(raw: Uint8Array): Promise<string[]> {
  const latin = Buffer.from(raw)
    .toString('latin1')
    .replace(/=\r?\n/g, '');
  const found = new Set(findUnreservedDomains(latin));
  const parsed = await PostalMime.parse(raw, { attachmentEncoding: 'arraybuffer' });
  const decoded = [
    parsed.text ?? '',
    parsed.html ?? '',
    ...parsed.headers.map((h) => h.value),
    ...parsed.attachments.map((a) =>
      Buffer.from(new Uint8Array(a.content as ArrayBuffer)).toString('utf8'),
    ),
  ].join('\n');
  for (const d of findUnreservedDomains(decoded)) found.add(d);
  return [...found].filter((d) => !NAMESPACE_ALLOWLIST.has(d));
}

describe('fabricated data only', () => {
  it('recognises reserved and unreserved domains', () => {
    for (const d of [
      'example.com',
      'mail.example.org',
      'x.example',
      'a.b.test',
      'sentinel.invalid',
      'localhost',
    ]) {
      expect(isReservedDomain(d), d).toBe(true);
    }
    for (const d of [
      'example.co',
      'gmail.com',
      'examples.com',
      'test.com',
      'example.com.evil.net',
    ]) {
      expect(isReservedDomain(d), d).toBe(false);
    }
    expect(
      findUnreservedDomains('write to a@real-company.com or https://real.org/x and b@example.org'),
    ).toEqual(['real-company.com', 'real.org']);
  });

  it('persona owners, contacts and identities use reserved domains', () => {
    for (const p of Object.values(PERSONAS)) {
      expect(isReservedDomain(p.owner.address.split('@')[1] ?? '')).toBe(true);
      for (const c of Object.values(p.contacts))
        expect(isReservedDomain(c.address.split('@')[1] ?? ''), c.address).toBe(true);
      for (const i of p.identities)
        expect(isReservedDomain(i.address.split('@')[1] ?? ''), i.address).toBe(true);
    }
  });

  it.each(['personal', 'work'] as const)(
    'every domain in the %s demo inbox is reserved',
    async (persona) => {
      const ds = await createDataset({
        dataset: 'demo',
        persona,
        now: NOW,
        largeAttachmentBytes: 4096,
      });
      for (const m of ds.messages()) {
        expect(await unreserved(m.raw()), m.id).toEqual([]);
        for (const a of [...m.headers.from, ...m.headers.to, ...m.headers.cc, ...m.headers.bcc]) {
          expect(isReservedDomain(a.address.split('@')[1] ?? ''), a.address).toBe(true);
        }
      }
    },
  );

  it('every domain in edge, hostile and prompt-injection fixtures is reserved', async () => {
    for (const f of allFixtures(NOW)) expect(await unreserved(f.raw), f.id).toEqual([]);
  });

  it('every domain in the large dataset, live demo and conformance fixture is reserved', async () => {
    const large = await createDataset({ dataset: 'large', now: NOW, count: 3000 });
    for (const m of large.messages())
      expect(findUnreservedDomains(Buffer.from(m.raw()).toString('utf8')), m.id).toEqual([]);
    for (const persona of ['personal', 'work'] as const) {
      for (let n = 0; n < 12; n++) {
        const m = await liveDemoMessage({ persona, seed: 'x', n, now: NOW });
        expect(await unreserved(m.raw())).toEqual([]);
      }
    }
    for (const m of (await buildConformanceFixture(NOW)).messages)
      expect(await unreserved(m.raw)).toEqual([]);
  });
});
