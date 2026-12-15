import { describe, expect, it } from 'vitest';
import { type LinkResolver, plainText } from '../src/data/markdown';
import {
  PROVIDERS_DOC,
  STATUSES,
  parseProviderMatrix,
  parseStatus,
  providerName,
  supportedProviders,
} from '../src/data/providers';
import { SiteDataError, readRepoFile } from '../src/data/repo';
import { loadSiteData } from '../src/data/site';

const keep: LinkResolver = (href) => href;

describe('provider matrix', () => {
  it('maps status cells and rejects anything unknown', () => {
    expect(parseStatus('`implemented`')).toEqual({ status: 'implemented', note: '' });
    expect(parseStatus('`fixture-tested` (part of the server)')).toEqual({
      status: 'fixture-tested',
      note: '(part of the server)',
    });
    expect(parseStatus('planned')).toEqual({ status: 'planned', note: '' });
    expect(parseStatus('planned, not built')).toEqual({ status: 'planned', note: ', not built' });
    expect(parseStatus('not supported')).toEqual({ status: 'not-supported', note: '' });
    expect(() => parseStatus('works great')).toThrow(SiteDataError);
    expect(() => parseStatus('`supported`')).toThrow(SiteDataError);
  });

  it('reads a synthetic document', () => {
    const md = [
      '# Providers doc',
      '## What the statuses mean',
      '| Status | Meaning |',
      '| --- | --- |',
      '| `implemented` | Code exists. |',
      '## Providers',
      '| Provider | Adapter, preset id | Sign-in | Status | Guide |',
      '| --- | --- | --- | --- | --- |',
      '| Example Mail | IMAP/SMTP, `example`, `example-pro` | app password | `implemented` | [example.md](example.md) |',
      '| Future Mail | Future API | | planned | |',
      '## Capability matrix',
      '| Capability | IMAP/SMTP |',
      '| --- | --- |',
      '| Done | with MOVE |',
    ].join('\n');
    const matrix = parseProviderMatrix(md, keep);
    expect(matrix.statuses.map((s) => s.status)).toEqual(['implemented']);
    expect(
      matrix.providers.map((p) => [providerName(p), p.adapter, p.presetIds, p.status]),
    ).toEqual([
      ['Example Mail', 'IMAP/SMTP', ['example', 'example-pro'], 'implemented'],
      ['Future Mail', 'Future API', [], 'planned'],
    ]);
    expect(supportedProviders(matrix).map(providerName)).toEqual(['Example Mail']);
    expect(matrix.capabilities.headers).toEqual(['Capability', 'IMAP/SMTP']);
    expect(() =>
      parseProviderMatrix(md.replace('`implemented` | [example', '`great` | [example'), keep),
    ).toThrow(SiteDataError);
  });

  it('reads the repository document with honest statuses', () => {
    const { providers, statuses } = loadSiteData().providers;
    expect(providers.length).toBeGreaterThanOrEqual(5);
    for (const p of providers) expect(STATUSES).toContain(p.status);
    expect(statuses.length).toBeGreaterThanOrEqual(3);
    // Every guide link points at GitHub (checked for existence when resolved).
    for (const p of providers) {
      for (const node of p.guide)
        if (node.t === 'link') expect(node.href).toMatch(/^https:\/\/github\.com\//);
    }
  });

  it('agrees with the preset statuses in code', () => {
    // presets.rs: `public(...)` presets are SupportStatus::Implemented; the custom preset is FixtureTested.
    const rust = readRepoFile('crates/offtray-provider-imap/src/presets.rs');
    const body = rust.slice(rust.indexOf('pub fn presets()'));
    const publicIds = [...body.matchAll(/public\(\s*"([^"]+)"/g)].map((m) => m[1] ?? '');
    expect(publicIds.length).toBeGreaterThan(0);
    expect(body).toMatch(/let public = [\s\S]*?status: SupportStatus::Implemented/);
    expect(body).toMatch(/id: CUSTOM_PRESET_ID[\s\S]*?status: SupportStatus::FixtureTested/);
    const customId = /pub const CUSTOM_PRESET_ID: &str = "([^"]+)"/.exec(rust)?.[1] ?? 'custom';

    const { providers } = loadSiteData().providers;
    const byPreset = new Map(
      providers.flatMap((p) => p.presetIds.map((id) => [id, p.status] as const)),
    );
    for (const id of publicIds) expect([id, byPreset.get(id)]).toEqual([id, 'implemented']);
    expect(byPreset.get(customId)).toBe('fixture-tested');
  });

  it('fails loudly when the document changes shape', () => {
    const md = readRepoFile(PROVIDERS_DOC);
    expect(() => parseProviderMatrix(md.replace('## Providers', '## Mail services'), keep)).toThrow(
      SiteDataError,
    );
    expect(plainText(parseProviderMatrix(md, keep).providers[0]?.name ?? [])).not.toBe('');
  });
});
