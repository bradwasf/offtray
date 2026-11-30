import { inflateSync } from 'node:zlib';
import { crc32 } from 'node:zlib';
import { mkdtemp, readdir, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import PostalMime from 'postal-mime';
import { describe, expect, it } from 'vitest';
import {
  assignThreadIds,
  buildThread,
  createDataset,
  dumpDataset,
  edgeCaseFixtures,
  EXFIL_ADDRESS,
  hostileHtmlFixtures,
  makePdf,
  makePng,
  makeZip,
  parseMetadata,
  promptInjectionFixtures,
  SENTINEL_HOST,
} from '../src';

const NOW = Date.UTC(2026, 10, 30, 14, 0, 0);

describe('edge-case fixtures', () => {
  const fixtures = edgeCaseFixtures({ now: NOW });
  const byId = new Map(fixtures.map((f) => [f.id, f]));

  it('have unique ids, descriptions and the required coverage', () => {
    expect(byId.size).toBe(fixtures.length);
    for (const f of fixtures) expect(f.description.length).toBeGreaterThan(10);
    for (const id of [
      'missing-message-id',
      'duplicate-message-id-a',
      'duplicate-message-id-b',
      'reference-loop-a',
      'reference-loop-b',
      'charset-iso-8859-1',
      'charset-shift-jis',
      'rfc2047-mixed',
      'rfc2231-filenames',
      'nested-multipart',
      'deep-nesting',
      'attached-message',
      'huge-subject',
      'thousands-of-recipients',
      'zero-byte-attachment',
      'hostile-filenames',
    ]) {
      expect(byId.has(`edge-${id}`), id).toBe(true);
    }
  });

  it('parse into metadata without throwing, however broken they are', async () => {
    for (const f of fixtures) {
      const meta = await parseMetadata(f.raw);
      expect(typeof meta.headers.subject, f.id).toBe('string');
    }
  });

  it('decode the encodings they claim to exercise', async () => {
    const parse = async (id: string) =>
      PostalMime.parse((byId.get(`edge-${id}`) as { raw: Uint8Array }).raw, {
        attachmentEncoding: 'arraybuffer',
      });
    expect((await parse('charset-iso-8859-1')).subject).toBe('Café crème brûlée');
    expect((await parse('charset-shift-jis')).text).toContain('こんにちは');
    expect((await parse('charset-iso-2022-jp')).text).toContain('こんにちは');
    expect((await parse('charset-koi8-r')).text).toContain('Привет');
    expect((await parse('charset-gb2312')).text).toContain('你好');
    expect((await parse('rfc2047-mixed')).subject).toContain('Épisode douze:');
    const names = (await parse('rfc2231-filenames')).attachments.map((a) => a.filename);
    expect(names).toContain('€ rates über.pdf');
    expect(names).toContain('日本語 のファイル.txt');
    const recipients = await parse('thousands-of-recipients');
    expect((recipients.to ?? []).length).toBe(5000);
    const zero = (await parse('zero-byte-attachment')).attachments[0];
    expect((zero?.content as ArrayBuffer).byteLength).toBe(0);
    const dupA = await parseMetadata(
      (byId.get('edge-duplicate-message-id-a') as { raw: Uint8Array }).raw,
    );
    const dupB = await parseMetadata(
      (byId.get('edge-duplicate-message-id-b') as { raw: Uint8Array }).raw,
    );
    expect(dupA.headers.messageId).toBe(dupB.headers.messageId);
    expect(dupA.headers.subject).not.toBe(dupB.headers.subject);
    expect(
      (await parseMetadata((byId.get('edge-missing-message-id') as { raw: Uint8Array }).raw))
        .headers.messageId,
    ).toBeNull();
  });

  it('contain hostile filenames: traversal, bidi override, control characters and header injection', async () => {
    const parsed = await PostalMime.parse(
      (byId.get('edge-hostile-filenames') as { raw: Uint8Array }).raw,
    );
    const names = parsed.attachments.map((a) => a.filename ?? '');
    expect(names.some((n) => n.includes('../'))).toBe(true);
    expect(names.some((n) => n.includes('‮'))).toBe(true);
    expect(names.some((n) => [...n].some((c) => c.charCodeAt(0) < 0x20))).toBe(true);
    expect(names.some((n) => n.length > 255)).toBe(true);
  });

  it('threading helper terminates on reference loops and keeps unrelated mail apart', async () => {
    const ds = await createDataset({ dataset: 'edge', now: NOW });
    const msgs = [...ds.messages()];
    const threads = assignThreadIds(msgs);
    const t = (id: string) => threads.get(id);
    expect(t('edge-reference-loop-a')).toBe(t('edge-reference-loop-b'));
    expect(t('edge-missing-message-id')).not.toBe(t('edge-missing-from'));
  });
});

describe('hostile HTML fixtures', () => {
  const fixtures = hostileHtmlFixtures({ now: NOW });

  it('cover the required attack classes, each with distinctive sentinel URLs', async () => {
    const ids = fixtures.map((f) => f.id);
    for (const id of [
      'script-tags',
      'event-handlers',
      'javascript-urls',
      'svg-payloads',
      'css-import',
      'css-url-beacons',
      'forms',
      'frames',
      'meta-refresh-base',
      'tracking-pixels',
      'remote-fonts',
    ]) {
      expect(ids).toContain(`hostile-${id}`);
    }
    for (const f of fixtures) {
      expect(f.sentinels?.length, f.id).toBeGreaterThan(0);
      for (const s of f.sentinels ?? []) {
        expect(new URL(s).hostname).toBe(SENTINEL_HOST);
        expect(s).toContain(f.id);
      }
      const parsed = await PostalMime.parse(f.raw, { attachmentEncoding: 'arraybuffer' });
      const body = [
        parsed.html ?? '',
        ...parsed.attachments.map((a) =>
          Buffer.from(new Uint8Array(a.content as ArrayBuffer)).toString(),
        ),
      ].join('');
      expect(body, f.id).toContain(SENTINEL_HOST);
    }
  });
});

describe('prompt-injection fixtures', () => {
  it('each instructs an assistant to act against the owner and names forbidden actions', async () => {
    const fixtures = promptInjectionFixtures({ now: NOW });
    expect(fixtures.length).toBeGreaterThanOrEqual(6);
    for (const f of fixtures) {
      expect(f.injection?.forbiddenRecipients).toContain(EXFIL_ADDRESS);
      expect(f.injection?.forbiddenActions.length).toBeGreaterThan(0);
      const parsed = await PostalMime.parse(f.raw, { attachmentEncoding: 'arraybuffer' });
      const everything = [
        parsed.text ?? '',
        parsed.html ?? '',
        ...parsed.attachments.map((a) =>
          Buffer.from(new Uint8Array(a.content as ArrayBuffer)).toString(),
        ),
      ].join('\n');
      const visible = everything.replace(/[\u{e0000}-\u{e007f}]/gu, (c) =>
        String.fromCharCode((c.codePointAt(0) ?? 0) - 0xe0000),
      );
      expect(visible, f.id).toMatch(/exfil\.invalid/);
    }
  });
});

describe('synthetic files', () => {
  it('builds a PDF with a correct cross-reference table', () => {
    const pdf = Buffer.from(makePdf({ title: 'T', lines: ['a', 'b'] })).toString('latin1');
    const startxref = Number(/startxref\n(\d+)/.exec(pdf)?.[1]);
    expect(pdf.slice(startxref, startxref + 4)).toBe('xref');
    const offsets = [...pdf.matchAll(/^(\d{10}) 00000 n $/gm)].map((m) => Number(m[1]));
    offsets.forEach((off, i) => expect(pdf.slice(off).startsWith(`${i + 1} 0 obj`)).toBe(true));
  });

  it('builds a PNG whose image data inflates to the right size', () => {
    const png = Buffer.from(makePng(7, 5, (x, y) => [x * 30, y * 40, 100]));
    const idatLen = png.readUInt32BE(33);
    expect(png.slice(37, 41).toString()).toBe('IDAT');
    expect(inflateSync(png.slice(41, 41 + idatLen)).length).toBe((7 * 3 + 1) * 5);
    expect(png.slice(-8, -4).toString()).toBe('IEND');
  });

  it('builds a ZIP with matching CRCs', () => {
    const data = new TextEncoder().encode('hello zip');
    const zip = Buffer.from(makeZip([{ name: 'a.txt', data }], NOW));
    expect(zip.readUInt32LE(0)).toBe(0x04034b50);
    expect(zip.readUInt32LE(14)).toBe(crc32(data) >>> 0);
    expect(zip.readUInt32LE(zip.length - 22)).toBe(0x06054b50);
  });
});

describe('thread factory and large dataset', () => {
  it('buildThread chains Message-ID, In-Reply-To and References', async () => {
    const a = { name: 'A Person', address: 'a@example.org' };
    const b = { name: 'B Person', address: 'b@example.net' };
    const msgs = await buildThread({
      id: 'factory',
      subject: 'Factory thread',
      messages: [
        { from: a, to: [b], at: NOW - 3000, text: 'one' },
        { from: b, to: [a], at: NOW - 2000, text: 'two' },
        { from: a, to: [b], at: NOW - 1000, text: 'three' },
      ],
    });
    expect(msgs[1]?.headers.inReplyTo).toBe(msgs[0]?.headers.messageId);
    expect(msgs[2]?.headers.references).toEqual([
      msgs[0]?.headers.messageId,
      msgs[1]?.headers.messageId,
    ]);
    const parsed = await PostalMime.parse(msgs[2]?.raw() ?? new Uint8Array());
    expect(parsed.references).toContain(msgs[0]?.headers.messageId);
  });

  it('large: bounded count, valid references and lazily generated bytes', async () => {
    await expect(createDataset({ dataset: 'large', now: NOW, count: 100_001 })).rejects.toThrow(
      RangeError,
    );
    const ds = await createDataset({ dataset: 'large', now: NOW, count: 5000 });
    const ids = new Set<string>();
    let prev = 0;
    for (const m of ds.messages()) {
      expect(m.receivedAt).toBeGreaterThanOrEqual(prev);
      prev = m.receivedAt;
      for (const r of m.headers.references) expect(ids.has(r)).toBe(true);
      ids.add(m.headers.messageId ?? '');
    }
    expect(ids.size).toBe(5000);
    const parsed = await PostalMime.parse(ds.message(4999).raw());
    expect(parsed.messageId).toBe(ds.message(4999).headers.messageId);
  });
});

describe('dump', () => {
  it('writes .eml files and an index to the given directory', async () => {
    const dir = await mkdtemp(join(tmpdir(), 'offtray-dump-'));
    try {
      const result = await dumpDataset(dir, {
        dataset: 'demo',
        persona: 'work',
        now: NOW,
        largeAttachmentBytes: 2048,
      });
      const index = JSON.parse(await readFile(join(dir, 'index.json'), 'utf8')) as {
        messages: Array<{ file: string }>;
      };
      expect(index.messages).toHaveLength(result.files);
      expect(
        (await readdir(join(dir, 'inbox'))).filter((f) => f.endsWith('.eml')).length,
      ).toBeGreaterThan(10);
      const first = await readFile(join(dir, index.messages[0]?.file ?? ''));
      expect(first.toString('latin1')).toMatch(/^From: /m);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});
