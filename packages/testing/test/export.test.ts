/**
 * The committed fixture packs in `<repo>/fixtures/` must equal what the
 * generator produces, and everything in them must be fabricated.
 * Fix a failure with: corepack pnpm --filter @offtray/testing fixtures:export
 */
import { createHash } from 'node:crypto';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import {
  buildFixturePacks,
  CHECKSUM_FILE,
  findUnreservedDomains,
  isReservedDomain,
  PACK_FILES,
  PACK_LARGE_ATTACHMENT_BYTES,
  REFERENCE_NOW,
  SENTINEL_HOST,
} from '../src';
import { findUnreservedInRaw, findUnreservedInText } from '../src/export/scan';

const fixturesDir = join(resolve(dirname(fileURLToPath(import.meta.url)), '../../..'), 'fixtures');
const HINT = 'run: corepack pnpm --filter @offtray/testing fixtures:export';

let generated: Map<string, string>;
const committed = (name: string): string => readFileSync(join(fixturesDir, name), 'utf8');
const parsed = (name: string): Record<string, unknown> =>
  JSON.parse(committed(name)) as Record<string, unknown>;

beforeAll(async () => {
  generated = await buildFixturePacks();
}, 120_000);

describe('committed fixture packs', () => {
  it('are up to date with the generator', () => {
    for (const [name, text] of generated) {
      let onDisk: string;
      try {
        onDisk = committed(name);
      } catch {
        throw new Error(`fixtures/${name} is missing; ${HINT}`);
      }
      if (onDisk !== text) throw new Error(`fixtures/${name} is stale; ${HINT}`);
    }
  });

  it('contain exactly the generated files (plus the hand-written README)', () => {
    const onDisk = readdirSync(fixturesDir).sort();
    expect(onDisk).toEqual([...generated.keys(), 'README.md'].sort());
    expect([...PACK_FILES, CHECKSUM_FILE].sort()).toEqual([...generated.keys()].sort());
  });

  it('are byte-for-byte reproducible', async () => {
    const again = await buildFixturePacks();
    expect([...again.keys()]).toEqual([...generated.keys()]);
    for (const [name, text] of generated) expect(again.get(name) === text, name).toBe(true);
  }, 120_000);

  it('use LF line endings, end with one newline and carry no wall-clock value', () => {
    for (const [name, text] of generated) {
      expect(text.includes('\r'), name).toBe(false);
      expect(text.endsWith('\n') && !text.endsWith('\n\n'), name).toBe(true);
    }
    for (const name of PACK_FILES) {
      expect(parsed(name).referenceNow, name).toBe(REFERENCE_NOW);
    }
  });

  it('SHA256SUMS matches the files on disk', () => {
    const lines = committed(CHECKSUM_FILE).trimEnd().split('\n');
    expect(lines.map((l) => l.slice(66))).toEqual([...PACK_FILES].sort());
    for (const line of lines) {
      const [hash, name] = [line.slice(0, 64), line.slice(66)];
      const actual = createHash('sha256')
        .update(readFileSync(join(fixturesDir, name)))
        .digest('hex');
      expect(actual, name).toBe(hash);
    }
  });
});

interface PackMessage {
  id: string;
  rawBase64: string;
  sizeBytes: number;
  offsetMs: number;
  [key: string]: unknown;
}

describe('fabricated data only', () => {
  it.each([...PACK_FILES])(
    'every host and address in %s is on a reserved domain',
    async (name) => {
      // Base64 payloads are decoded and scanned message by message below. Snippets are
      // excerpts of the bodies scanned there, cut at a fixed length, so a URL can end
      // mid-host ("https://track.parce"), which would be a false positive.
      const text = committed(name)
        .replace(/"rawBase64":"[A-Za-z0-9+/=]*"/g, '"rawBase64":""')
        .replace(/"snippet":"(?:[^"\\]|\\.)*"/g, '"snippet":""');
      expect(findUnreservedInText(text), `${name} text`).toEqual([]);
      const pack = parsed(name);
      const messages = (pack.messages ?? []) as PackMessage[];
      expect(messages.length).toBeGreaterThan(0);
      for (const m of messages) {
        const raw = Buffer.from(m.rawBase64, 'base64');
        expect(raw.length, `${m.id} size`).toBe(m.sizeBytes);
        expect(await findUnreservedInRaw(raw), m.id).toEqual([]);
      }
    },
    120_000,
  );

  it('the sanitizer corpus uses reserved hosts only (www.w3.org excepted)', () => {
    const corpus = parsed('hostile-html.json').sanitizerCorpus as {
      samples: Array<{ id: string; html: string; urls: string[] }>;
    };
    const hosts = new Set<string>();
    for (const s of corpus.samples) {
      expect(findUnreservedInText(s.html), s.id).toEqual([]);
      for (const url of s.urls) {
        const host = /^(?:https?:)?\/\/([^/:?#]+)/.exec(url)?.[1] ?? '';
        hosts.add(host);
        expect(isReservedDomain(host) || host === 'www.w3.org', `${s.id} ${url}`).toBe(true);
      }
    }
    expect(hosts.size).toBeGreaterThan(0);
    // The raw scanner would flag these if they were real.
    expect(findUnreservedDomains('https://tracker.example.net/x')).toEqual([]);
  });
});

describe('pack structure', () => {
  it.each(['demo-personal.json', 'demo-work.json'])('%s is consistent', (name) => {
    const pack = parsed(name) as {
      persona: string;
      largeAttachmentBytes: number;
      nominalLargeAttachmentBytes: number;
      mailboxes: Record<'labels' | 'folders', Array<{ key: string; parentKey: string | null }>>;
      messageCount: number;
      messages: Array<
        PackMessage & {
          labelKeys: string[];
          folderKey: string;
          threadKey: string;
          nominalSizeBytes?: number;
          tags: string[];
        }
      >;
    };
    expect(pack.largeAttachmentBytes).toBe(PACK_LARGE_ATTACHMENT_BYTES);
    expect(pack.nominalLargeAttachmentBytes).toBe(24 * 1024 * 1024);
    expect(Buffer.byteLength(committed(name))).toBeLessThan(4 * 1024 * 1024);
    expect(pack.messages).toHaveLength(pack.messageCount);
    expect(new Set(pack.messages.map((m) => m.id)).size).toBe(pack.messageCount);

    const labelKeys = new Set(pack.mailboxes.labels.map((m) => m.key));
    const folderKeys = new Set(pack.mailboxes.folders.map((m) => m.key));
    expect(labelKeys.has('archive')).toBe(false);
    expect(folderKeys.has('archive')).toBe(true);
    for (const list of [pack.mailboxes.labels, pack.mailboxes.folders]) {
      const keys = new Set(list.map((m) => m.key));
      expect(keys.size).toBe(list.length);
      for (const m of list) expect(m.parentKey === null || keys.has(m.parentKey), m.key).toBe(true);
    }
    for (const m of pack.messages) {
      expect(m.offsetMs, m.id).toBeLessThanOrEqual(0);
      expect(folderKeys.has(m.folderKey), m.id).toBe(true);
      for (const k of m.labelKeys) expect(labelKeys.has(k), `${m.id} ${k}`).toBe(true);
      expect(m.threadKey.length).toBeGreaterThan(0);
    }
    const large = pack.messages.filter((m) => m.tags.includes('large-attachment'));
    expect(large.length).toBe(pack.persona === 'work' ? 1 : 0);
    for (const m of large) expect(m.nominalSizeBytes).toBeGreaterThan(24 * 1024 * 1024);
  });

  it('the sanitizer corpus keeps all 167 samples with unique ids and a separate array', () => {
    const pack = parsed('hostile-html.json') as {
      sentinelHost: string;
      messages: Array<PackMessage & { html: string | null; sentinels: string[] }>;
      sanitizerCorpus: { count: number; samples: Array<{ id: string; category: string }> };
    };
    expect(pack.sentinelHost).toBe(SENTINEL_HOST);
    expect(pack.sanitizerCorpus.count).toBe(167);
    expect(pack.sanitizerCorpus.samples).toHaveLength(167);
    expect(new Set(pack.sanitizerCorpus.samples.map((s) => s.id)).size).toBe(167);
    expect(new Set(pack.sanitizerCorpus.samples.map((s) => s.category)).size).toBe(8);
    for (const m of pack.messages) expect(m.sentinels.length, m.id).toBeGreaterThan(0);
  });
});
