import {
  BookOpen,
  FileText,
  GitPullRequest,
  HeartHandshake,
  Map as MapIcon,
  Plug,
  Scale,
  ShieldCheck,
} from 'lucide-react';
import { plainText } from '../../data/markdown';
import type { Ctx } from '../layout';
import { Card, Md, Out, PageHeader } from '../ui';

export function Docs({ ctx }: { ctx: Ctx }) {
  const { site } = ctx;
  const name = site.identity.displayName;
  return (
    <div className="container">
      <PageHeader eyebrow="Documentation" title="Guides and reference">
        <p>
          Install {name} on your Mac, connect your first mailbox and learn how your mail is
          protected.
        </p>
      </PageHeader>

      <section className="section" aria-labelledby="sections">
        <h2 id="sections" className="section__title">
          Guides by topic
        </h2>
        <ul className="doc-list">
          {site.docs
            .filter((d) => !['Self-hosting', 'Notifications'].includes(plainText(d.title)))
            .map((d) => (
              <li key={plainText(d.title)} className="doc-list__item">
                <span className="doc-list__icon">
                  <BookOpen aria-hidden="true" focusable="false" size={18} strokeWidth={1.75} />
                </span>
                <div>
                  <h3 className="doc-list__title">
                    <Md nodes={d.title} />
                  </h3>
                  <p className="doc-list__text">
                    <Md nodes={d.description} />
                  </p>
                </div>
              </li>
            ))}
        </ul>
        <p className="more">
          <Out href={site.repo('docs/README.md')}>Documentation index on GitHub</Out>
        </p>
      </section>

      <section className="section" aria-labelledby="contribute">
        <h2 id="contribute" className="section__title">
          Contribute
        </h2>
        <p className="section__lede">
          {name} is open source and built in the open. Contributions are welcome: code, provider
          reports, documentation fixes and careful bug reports.
        </p>
        <div className="grid grid--3">
          <Card
            icon={GitPullRequest}
            title={<Out href={site.repo('CONTRIBUTING.md')}>Contributing guide</Out>}
          >
            <p>Workflow, commands, conventions and what a change needs before review.</p>
          </Card>
          <Card
            icon={Plug}
            title={
              <Out href={site.repo('docs/providers/adding-a-provider.md')}>Adding a provider</Out>
            }
          >
            <p>The adapter trait, honest capabilities and the conformance suite.</p>
          </Card>
          <Card
            icon={FileText}
            title={<Out href={site.repo('docs/architecture/ARCHITECTURE.md')}>Architecture</Out>}
          >
            <p>The binding design and its security invariants, with decision records.</p>
          </Card>
          <Card icon={MapIcon} title={<Out href={site.repo('ROADMAP.md')}>Roadmap</Out>}>
            <p>What comes next and why, in honest phases rather than dates.</p>
          </Card>
          <Card
            icon={ShieldCheck}
            title={<Out href={site.repo('SECURITY.md')}>Security policy</Out>}
          >
            <p>How to report a vulnerability privately, and what is in scope.</p>
          </Card>
          <Card
            icon={HeartHandshake}
            title={<Out href={site.repo('CODE_OF_CONDUCT.md')}>Code of conduct</Out>}
          >
            <p>How we work with each other.</p>
          </Card>
        </div>
        <p className="more">
          <Out href={site.identity.repositoryUrl}>Source code on GitHub</Out>
          <span className="more__sep" aria-hidden="true">
            ·
          </span>
          <Out href={site.repo('LICENSE')}>
            <Scale
              aria-hidden="true"
              focusable="false"
              size={14}
              strokeWidth={2}
              className="icon"
            />{' '}
            {ctx.license} license
          </Out>
        </p>
      </section>
    </div>
  );
}
