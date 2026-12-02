// Release history from CHANGELOG.md (Keep a Changelog format). The changelog
// is also how the site knows whether a release exists: only a version
// heading with a date (`## [1.2.3] - 2027-01-31`) counts as released.
import { type Block, type LinkResolver, parseBlocks } from './markdown';
import { SiteDataError } from './repo';

export interface ChangeGroup {
  /** Added, Changed, Fixed, Security, ... */
  readonly heading: string;
  readonly blocks: readonly Block[];
}

export interface ChangelogEntry {
  /** `null` for the Unreleased section. */
  readonly version: string | null;
  /** ISO date of the release; `null` when unreleased. */
  readonly date: string | null;
  readonly groups: readonly ChangeGroup[];
}

export interface Changelog {
  readonly entries: readonly ChangelogEntry[];
  /** The newest dated release, if there is one. */
  readonly latestRelease: ChangelogEntry | undefined;
}

const VERSION_HEADING = /^## \[([^\]]+)\](?:\s+-\s+(\d{4}-\d{2}-\d{2}))?\s*$/;

export function parseChangelog(markdown: string, resolve: LinkResolver): Changelog {
  const entries: ChangelogEntry[] = [];
  let current: { version: string | null; date: string | null; groups: ChangeGroup[] } | undefined;
  let group: { heading: string; lines: string[] } | undefined;

  const closeGroup = () => {
    if (current && group) {
      current.groups.push({
        heading: group.heading,
        blocks: parseBlocks(group.lines.join('\n'), resolve),
      });
    }
    group = undefined;
  };
  const closeEntry = () => {
    closeGroup();
    if (current) entries.push(current);
    current = undefined;
  };

  for (const line of markdown.split(/\r?\n/)) {
    // Link reference definitions (`[1.0.0]: https://...`) are not content.
    if (/^\[[^\]]+\]:\s+\S/.test(line)) continue;
    if (line.startsWith('## ')) {
      closeEntry();
      const m = VERSION_HEADING.exec(line);
      if (!m) throw new SiteDataError(`CHANGELOG.md: unrecognised heading "${line}"`);
      const label = m[1] ?? '';
      if (label.toLowerCase() === 'unreleased') {
        if (m[2]) throw new SiteDataError('CHANGELOG.md: the Unreleased section has a date');
        current = { version: null, date: null, groups: [] };
      } else {
        if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(label)) {
          throw new SiteDataError(`CHANGELOG.md: "${label}" is not a version`);
        }
        if (!m[2]) throw new SiteDataError(`CHANGELOG.md: version ${label} has no release date`);
        current = { version: label, date: m[2], groups: [] };
      }
    } else if (line.startsWith('### ')) {
      closeGroup();
      group = { heading: line.slice(4).trim(), lines: [] };
    } else if (group) {
      group.lines.push(line);
    } else if (current && line.trim() !== '') {
      throw new SiteDataError('CHANGELOG.md: text outside a ### group');
    }
  }
  closeEntry();

  return { entries, latestRelease: entries.find((e) => e.version !== null) };
}
