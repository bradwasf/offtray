import { Info, TriangleAlert } from 'lucide-react';
import { PROVIDERS_DOC } from '../../data/providers';
import type { Ctx } from '../layout';
import { Callout, DataTable, Md, Out, PageHeader, StatusBadge } from '../ui';

export function Providers({ ctx }: { ctx: Ctx }) {
  const { site } = ctx;
  const { providers, statuses, capabilities } = site.providers;
  const liveTested = providers.filter((p) => p.status === 'live-tested').length;
  return (
    <div className="container">
      <PageHeader eyebrow="Providers" title="Supported providers, with honest statuses">
        <p>
          {site.identity.displayName} keeps your mail where it is and syncs it through an adapter: a
          generic IMAP + SMTP adapter with presets, a Gmail API adapter, and a mock adapter for demo
          mode. Each provider is listed at the status it has actually reached. This page is
          generated from <Out href={site.repo(PROVIDERS_DOC)}>the provider documentation</Out> when
          the site is built.
        </p>
      </PageHeader>

      {liveTested === 0 ? (
        <Callout icon={TriangleAlert} tone="warning" title="No provider has been tested live yet">
          <p>
            Presets were checked against each provider’s own help pages, and the adapters pass a
            shared conformance suite against in-process protocol fakes. That is all. Expect
            surprises with real servers, and please report them.
          </p>
        </Callout>
      ) : null}

      <section className="section" aria-labelledby="matrix">
        <h2 id="matrix" className="section__title">
          Provider matrix
        </h2>
        <DataTable
          label="Providers and their status"
          headers={['Provider', 'Adapter', 'Sign-in', 'Status', 'Guide']}
          rows={providers.map((p) => [
            <Md key="name" nodes={p.name} />,
            <span key="adapter" className="cell-stack">
              {p.adapter}
              {p.presetIds.length ? (
                <span className="cell-meta">
                  {p.presetIds.map((id) => (
                    <code key={id}>{id}</code>
                  ))}
                </span>
              ) : null}
            </span>,
            <Md key="signin" nodes={p.signIn} />,
            <span key="status" className="cell-stack">
              <StatusBadge status={p.status} />
              {p.statusNote ? (
                <span className="cell-meta">{p.statusNote.replace(/^\(|\)$/g, '')}</span>
              ) : null}
            </span>,
            p.guide.length ? (
              <Md key="guide" nodes={p.guide} />
            ) : (
              <span key="guide" className="muted">
                none
              </span>
            ),
          ])}
        />
      </section>

      <section className="section" aria-labelledby="statuses">
        <h2 id="statuses" className="section__title">
          What the statuses mean
        </h2>
        <dl className="definitions">
          {statuses.map((s) => (
            <div key={s.status} className="definitions__row">
              <dt>
                <StatusBadge status={s.status} />
              </dt>
              <dd>
                <Md nodes={s.meaning} />
              </dd>
            </div>
          ))}
        </dl>
      </section>

      <section className="section" aria-labelledby="capabilities">
        <h2 id="capabilities" className="section__title">
          Capabilities by adapter
        </h2>
        <p className="section__lede">
          Adapters report capabilities honestly. A missing capability makes the action unavailable;
          it is never replaced by something destructive. For IMAP the values come from what the
          server advertises after connecting.
        </p>
        <DataTable
          label="Capabilities by adapter"
          headers={capabilities.headers}
          rows={capabilities.rows.map((row) => row.map((cell, i) => <Md key={i} nodes={cell} />))}
        />
      </section>

      <Callout icon={Info} title="Credentials">
        <p>
          App passwords and OAuth tokens are stored only in the secret store (the macOS Keychain, or
          an encrypted file on key-file installations), never in the database. Use app-specific
          passwords where your provider offers them, and never turn off two-factor authentication to
          use {site.identity.displayName}.
        </p>
      </Callout>
    </div>
  );
}
