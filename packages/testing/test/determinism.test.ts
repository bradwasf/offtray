import { afterEach, describe, expect, it, vi } from 'vitest';
import { createDataset, liveDemoMessage, type SyntheticDataset } from '../src';
import { buildConformanceFixture } from '../src/conformance';

const NOW = Date.UTC(2026, 10, 30, 14, 0, 0);

const digest = (ds: SyntheticDataset, limit = Infinity) => {
  const parts: string[] = [];
  let i = 0;
  for (const m of ds.messages()) {
    if (i++ >= limit) break;
    parts.push(JSON.stringify({ ...m, raw: undefined }), Buffer.from(m.raw()).toString('base64'));
  }
  return parts;
};

describe('determinism', () => {
  afterEach(() => vi.restoreAllMocks());

  it('never reads Math.random or Date.now while generating', async () => {
    const random = vi.spyOn(Math, 'random').mockImplementation(() => {
      throw new Error('Math.random used during generation');
    });
    const now = vi.spyOn(Date, 'now').mockImplementation(() => {
      throw new Error('Date.now used during generation');
    });
    for (const persona of ['personal', 'work'] as const) {
      const ds = await createDataset({
        dataset: 'demo',
        persona,
        now: NOW,
        largeAttachmentBytes: 4096,
      });
      for (const m of ds.messages()) m.raw();
    }
    for (const m of (await createDataset({ dataset: 'edge', now: NOW })).messages()) m.raw();
    const large = await createDataset({ dataset: 'large', now: NOW, count: 300 });
    for (const m of large.messages()) m.raw();
    await liveDemoMessage({ persona: 'work', seed: 's', n: 3, now: NOW });
    await buildConformanceFixture(NOW);
    expect(random).not.toHaveBeenCalled();
    expect(now).not.toHaveBeenCalled();
  });

  for (const spec of [
    { dataset: 'demo', persona: 'personal' },
    { dataset: 'demo', persona: 'work' },
    { dataset: 'edge', persona: 'personal' },
    { dataset: 'large', persona: 'work' },
  ] as const) {
    it(`same seed and now give byte-identical output: ${spec.dataset}/${spec.persona}`, async () => {
      const opts = {
        ...spec,
        now: NOW,
        seed: 'fixed-seed',
        count: 500,
        largeAttachmentBytes: 8192,
      };
      const a = await createDataset(opts);
      const b = await createDataset(opts);
      expect(digest(b)).toEqual(digest(a));
    });
  }

  it('a different seed or now changes the output', async () => {
    const base = {
      dataset: 'demo',
      persona: 'personal',
      now: NOW,
      largeAttachmentBytes: 4096,
    } as const;
    const a = digest(await createDataset({ ...base, seed: 'one' }), 5);
    expect(digest(await createDataset({ ...base, seed: 'two' }), 5)).not.toEqual(a);
    expect(
      digest(await createDataset({ ...base, seed: 'one', now: NOW + 3_600_000 }), 5),
    ).not.toEqual(a);
  });

  it('large messages are independent of generation order', async () => {
    const ds = await createDataset({ dataset: 'large', now: NOW, count: 2000 });
    const direct = ds.message(1234);
    for (const m of ds.messages()) void m.id;
    expect(Buffer.from(ds.message(1234).raw()).equals(Buffer.from(direct.raw()))).toBe(true);
  });
});
