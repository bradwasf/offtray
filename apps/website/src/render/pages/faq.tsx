import type { ReactNode } from 'react';
import { providerName } from '../../data/providers';
import type { Ctx } from '../layout';
import { Out, PageHeader } from '../ui';

function Q({ id, q, children }: { id: string; q: string; children: ReactNode }) {
  return (
    <section className="faq__item" aria-labelledby={id}>
      <h2 id={id}>{q}</h2>
      {children}
    </section>
  );
}

export function Faq({ ctx }: { ctx: Ctx }) {
  const { site, href } = ctx;
  const name = site.identity.displayName;
  const release = site.changelog.latestRelease;
  const all = site.providers.providers;
  const planned = all.filter((p) => p.status === 'planned').length;
  const liveTested = all.filter((p) => p.status === 'live-tested').length;
  const usable = all
    .filter((p) => !['planned', 'not-supported'].includes(p.status) && p.adapter !== 'mock')
    .map((p) => `${providerName(p)} (${p.adapter})`);
  return (
    <div className="container container--narrow">
      <PageHeader eyebrow="FAQ" title="Questions, answered plainly" />
      <div className="faq">
        <Q id="what" q={`Is ${name} a mail provider or a mail server?`}>
          <p>
            Neither. It is a mail <strong>client</strong> with its own sync engine, search and
            outbox. Your provider still receives, stores and delivers your mail; {name} keeps an
            encrypted working copy on a machine you control and gives you one interface for all your
            accounts.
          </p>
        </Q>
        <Q id="e2e" q="Is my mail end-to-end encrypted?">
          <p>
            No. Your server handles your mail in plaintext, and so does your provider. {name}{' '}
            encrypts its copy at rest and uses TLS for every connection it makes; it does not and
            cannot make ordinary email end-to-end encrypted. See{' '}
            <a href={href('security/')}>Security</a>.
          </p>
        </Q>
        <Q id="website" q="Does this website see my mail or my server?">
          <p>
            No. It is a set of static pages with no cookies, no analytics, no forms and no requests
            to other servers. It does not talk to your server, and your server does not talk to it.
          </p>
        </Q>
        <Q id="download" q="Can I download it?">
          <p>
            {release
              ? `Yes: version ${release.version ?? ''} is on GitHub Releases. `
              : 'Install the Mac beta with Homebrew on Apple Silicon. It builds locally and includes the mail server. There is no prebuilt download yet. '}
            <a href={href('download/')}>Download and build instructions</a>.
          </p>
        </Q>
        <Q id="providers" q="Which mail providers work?">
          <p>
            {usable.join('; ')}
            {planned ? '; more are planned' : ''}. Each has an honest status
            {liveTested === 0 ? ', and none has been verified against the live service yet' : ''}.
            See <a href={href('providers/')}>Providers</a>.
          </p>
        </Q>
        <Q id="platforms" q="What do I need to run it?">
          <p>
            A machine you control that stays on while you want mail to sync. The desktop app is for
            macOS on Apple Silicon. The server is one executable; the{' '}
            <Out href={site.repo('docs/self-hosting/README.md')}>self-hosting guide</Out> says which
            platforms have been tested and how.
          </p>
        </Q>
        <Q id="phone" q="How do I use it from my phone or another computer?">
          <p>
            Over a private network you control. Tailscale Serve is the recommended path; your own
            HTTPS reverse proxy or the built-in HTTPS listener also work. You register the exact
            HTTPS address in the server, then sign the new device in with a pairing code. Never
            expose the server to the public internet.{' '}
            <Out href={site.repo('docs/self-hosting/remote-access.md')}>Remote access guide</Out>.
          </p>
        </Q>
        <Q id="telemetry" q="Does it phone home?">
          <p>
            No. There is no analytics, no crash upload and no update check. The server connects only
            to the mail providers you add (and Google’s sign-in and Gmail endpoints for Gmail
            accounts). Every destination is listed in the{' '}
            <Out href={site.repo('docs/security/network-destinations.md')}>
              network destinations
            </Out>{' '}
            document.
          </p>
        </Q>
        <Q id="delete" q="Can it lose or delete my mail?">
          <p>
            It is designed not to. Done means the provider’s archive, never deletion; a missing
            provider capability makes an action unavailable instead of falling back to something
            destructive; and a send whose outcome is uncertain is never retried automatically. It is
            in beta. Keep your provider’s copy and use a dedicated test account.
          </p>
        </Q>
        <Q id="who" q="Who is behind it, and what does it cost?">
          <p>
            It is an open-source project under the {ctx.license} license, with no company, no paid
            tier, no support contract and no uptime promise. You pay only for the hardware you run
            it on.
          </p>
        </Q>
        <Q id="security-report" q="How do I report a security problem?">
          <p>
            Privately, as described in the{' '}
            <Out href={site.repo('SECURITY.md')}>security policy</Out>. Please do not open a public
            issue for a vulnerability.
          </p>
        </Q>
      </div>
    </div>
  );
}
