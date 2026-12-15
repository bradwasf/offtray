import type { ReactNode } from 'react';
import type { Ctx } from '../layout';
import { Out, PageHeader } from '../ui';

function Q({ id, q, children }: { id: string; q: string; children: ReactNode }) {
  return (
    <details className="faq__item" id={id}>
      <summary>{q}</summary>
      {children}
    </details>
  );
}

export function Faq({ ctx }: { ctx: Ctx }) {
  const { site, href } = ctx;
  const name = site.identity.displayName;
  return (
    <div className="container container--narrow">
      <PageHeader eyebrow="FAQ" title="Common questions" />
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
            Install {name} through Homebrew. It builds and signs the app locally on your Mac.{' '}
            <a href={href('download/')}>Download and build instructions</a>.
          </p>
        </Q>
        <Q id="providers" q="Which mail providers work?">
          <p>
            Connect Gmail, iCloud Mail, Outlook, Fastmail or another IMAP and SMTP account. See the{' '}
            <a href={href('providers/')}>full list of supported providers</a>.
          </p>
        </Q>
        <Q id="platforms" q="What do I need to run it?">
          <p>
            You need a Mac with Apple Silicon running macOS 14 or later, Homebrew and the Xcode
            Command Line Tools. The app includes the sync engine.
          </p>
        </Q>
        <Q id="phone" q="Which platforms do you support?">
          <p>
            We support the Mac app only. To use another Mac, you can connect it to the first one
            over a private network.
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
            destructive; and a send whose outcome is uncertain is never retried automatically. Keep
            a backup of important mail.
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
