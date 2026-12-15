import { Info } from 'lucide-react';
import type { Block } from '../../data/markdown';
import type { Ctx } from '../layout';
import { Callout, Md, Out, PageHeader } from '../ui';

function Blocks({ blocks }: { blocks: readonly Block[] }) {
  return (
    <>
      {blocks.map((b, i) =>
        b.kind === 'p' ? (
          <p key={i}>
            <Md nodes={b.text} />
          </p>
        ) : (
          <ul key={i}>
            {b.items.map((item, j) => (
              <li key={j}>
                <Md nodes={item} />
              </li>
            ))}
          </ul>
        ),
      )}
    </>
  );
}

const slug = (s: string) =>
  s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '');

export function Releases({ ctx }: { ctx: Ctx }) {
  const { site } = ctx;
  const { entries, latestRelease } = site.changelog;
  return (
    <div className="container container--narrow">
      <PageHeader eyebrow="Releases" title="Release history">
        <p>
          Follow changes to {site.identity.displayName} in the project{' '}
          <Out href={site.repo('CHANGELOG.md')}>changelog</Out>.
        </p>
      </PageHeader>
      {latestRelease ? null : (
        <Callout icon={Info} title="Install with Homebrew">
          <p>
            The formula builds a pinned source snapshot. There is no tagged release yet. See the{' '}
            <a href={ctx.href('download/')}>install guide</a> for Homebrew and manual builds.
          </p>
        </Callout>
      )}
      {entries
        .filter((entry) => entry.version || entry.groups.length)
        .map((entry) => {
          const id = entry.version ? `v${slug(entry.version)}` : 'unreleased';
          return (
            <section key={id} className="release" aria-labelledby={id}>
              <h2 id={id} className="release__title">
                {entry.version ? `Version ${entry.version}` : 'Unreleased'}
                {entry.date ? <span className="release__date">{entry.date}</span> : null}
              </h2>
              {entry.groups.map((g) => (
                <div key={g.heading} className="release__group">
                  <h3 id={`${id}-${slug(g.heading)}`}>{g.heading}</h3>
                  <Blocks blocks={g.blocks} />
                </div>
              ))}
            </section>
          );
        })}
    </div>
  );
}
