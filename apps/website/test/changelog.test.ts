import { describe, expect, it } from 'vitest';
import { parseChangelog } from '../src/data/changelog';
import { type LinkResolver, plainText } from '../src/data/markdown';
import { SiteDataError } from '../src/data/repo';
import { loadSiteData } from '../src/data/site';

const keep: LinkResolver = (href) => href;

const SAMPLE = `# Changelog

Intro text with a [link](https://keepachangelog.com/).

## [Unreleased]

### Added

- Something new,
  over two lines.

## [1.2.0] - 2027-03-01

### Fixed

- A fix with \`code\` and a [report](docs/report.md).

### Security

Fixes for a review:

- F-01: something.

## [1.1.0] - 2027-01-15

### Added

- First feature.

[Unreleased]: https://example.com/compare/v1.2.0...HEAD
[1.2.0]: https://example.com/releases/v1.2.0
`;

describe('changelog', () => {
  it('reads entries, groups and the latest dated release', () => {
    const log = parseChangelog(SAMPLE, keep);
    expect(log.entries.map((e) => [e.version, e.date])).toEqual([
      [null, null],
      ['1.2.0', '2027-03-01'],
      ['1.1.0', '2027-01-15'],
    ]);
    expect(log.latestRelease?.version).toBe('1.2.0');
    const [unreleased, v120] = log.entries;
    expect(unreleased?.groups[0]?.heading).toBe('Added');
    const added = unreleased?.groups[0]?.blocks[0];
    expect(added?.kind === 'list' ? added.items.map(plainText) : []).toEqual([
      'Something new, over two lines.',
    ]);
    expect(v120?.groups.map((g) => g.heading)).toEqual(['Fixed', 'Security']);
    expect(v120?.groups[1]?.blocks.map((b) => b.kind)).toEqual(['p', 'list']);
    // Link reference definitions at the end are not content.
    const last = log.entries[2]?.groups[0]?.blocks;
    expect(last?.length).toBe(1);
  });

  it('has no release when only Unreleased exists', () => {
    const log = parseChangelog('# Changelog\n\n## [Unreleased]\n\n### Added\n\n- x\n', keep);
    expect(log.latestRelease).toBeUndefined();
  });

  it('rejects versions without dates, dated Unreleased sections and stray headings', () => {
    expect(() => parseChangelog('## [1.0.0]\n### Added\n- x\n', keep)).toThrow(SiteDataError);
    expect(() => parseChangelog('## [Unreleased] - 2027-01-01\n', keep)).toThrow(SiteDataError);
    expect(() => parseChangelog('## [banana] - 2027-01-01\n', keep)).toThrow(SiteDataError);
    expect(() => parseChangelog('## Notes\n', keep)).toThrow(SiteDataError);
    expect(() => parseChangelog('## [Unreleased]\n- loose item\n', keep)).toThrow(SiteDataError);
  });

  it('reads the repository changelog; there is no release yet', () => {
    const { changelog } = loadSiteData();
    expect(changelog.entries[0]?.version).toBeNull();
    expect(changelog.entries[0]?.groups.length).toBeGreaterThan(0);
    // Until a dated version heading exists, the site must not claim a release.
    expect(changelog.latestRelease).toBe(changelog.entries.find((e) => e.version !== null));
  });
});
