import { Gauge, Palette, Search } from 'lucide-react';
import type { ReactNode } from 'react';
import type { Ctx } from '../layout';
import type { ShotKey } from '../shots';
import { Card, Out, PageHeader, Screenshot } from '../ui';

function Feature({
  id,
  title,
  shot,
  children,
}: {
  id: string;
  title: string;
  shot: ShotKey;
  children: ReactNode;
}) {
  return (
    <section className="feature" aria-labelledby={id}>
      <div className="feature__text">
        <h2 id={id}>{title}</h2>
        {children}
      </div>
      <Screenshot
        shot={shot}
        className="feature__shot"
        sizes="(min-width: 960px) 620px, calc(100vw - 32px)"
      />
    </section>
  );
}

export function Features({ ctx }: { ctx: Ctx }) {
  const { site } = ctx;
  const name = site.identity.displayName;
  return (
    <div className="container">
      <PageHeader eyebrow="Features" title="A mail client that stays out of your way">
        <p>
          Dense, quiet and fast to drive from the keyboard, with dark, OLED and light themes.
          Everything below runs today against synthetic data and protocol fakes; what has and has
          not been verified against real providers is on the{' '}
          <a href={ctx.href('providers/')}>providers page</a>.
        </p>
      </PageHeader>

      <Feature id="inbox" title="An inbox you finish" shot="inbox">
        <p>
          Conversations from every account in one list, or one account at a time.{' '}
          <strong>Done</strong> is the provider’s archive: it never deletes, and where a provider
          has no archive the action is simply unavailable. Mark all done counts the whole list on
          the server, asks with that number and offers one Undo for all of it.
        </p>
        <p>
          Pin, snooze and priority are kept by {name} itself and labelled as app-only. Snoozes
          survive a restart and wake when overdue.
        </p>
      </Feature>

      <Feature id="keyboard" title="Every action from the keyboard" shot="palette">
        <p>
          The command palette finds any action or view, and single-key shortcuts cover reply,
          forward, done, snooze, move and more. Every action goes through a durable outbox with an
          operation ID, so it applies once, shows immediately and rolls back visibly if the provider
          refuses it.
        </p>
      </Feature>

      <Feature id="sending" title="Sending you can take back" shot="composer">
        <p>
          Undo Send and scheduled send run on a durable, atomically claimed job. If a send’s outcome
          is uncertain, it is marked as such and <strong>never retried automatically</strong>: you
          decide whether it was sent or goes back to drafts. Scheduled sends that are long overdue
          wait for you to confirm them.
        </p>
      </Feature>

      <Feature id="hostile-mail" title="Hostile mail stays harmless" shot="newsletter">
        <p>
          Every message is treated as hostile, even from people you know. HTML is sanitized on the
          server with a strict allowlist and rendered only inside a sandboxed frame with no scripts,
          forms or popups. Remote images are removed and counted, and load only when you ask for
          that one message. Attachments are never opened automatically.
        </p>
      </Feature>

      <Feature id="devices" title="Your devices, and only yours" shot="devices">
        <p>
          A new server belongs to nobody until someone enters the one-time setup code from its own
          console. Further devices sign in with a passkey on an HTTPS address, a short-lived pairing
          code from a device that is already signed in, or a recovery code. You can see and sign out
          every device.
        </p>
      </Feature>

      <Feature id="remote" title="Reach it privately from anywhere" shot="hosting">
        <p>
          The server answers only on its own machine until you choose a private way in: Tailscale
          Serve (recommended), your own HTTPS reverse proxy, or the built-in HTTPS listener with
          your certificate. Each address you use is registered explicitly; anything else is refused.
        </p>
      </Feature>

      <Feature id="desktop" title="A small macOS app" shot="desktopWelcome">
        <p>
          The desktop app either runs the server on your Mac, with its keys in your login Keychain,
          or connects to a server you host elsewhere and runs no mail engine itself. It is a
          locked-down Tauri shell with the App Sandbox on. Today it exists only as local development
          builds you make yourself; see <a href={ctx.href('download/')}>Download</a>.
        </p>
      </Feature>

      <section className="section" aria-labelledby="more-features">
        <h2 id="more-features" className="section__title">
          And underneath
        </h2>
        <div className="grid grid--3">
          <Card icon={Search} title="Local, encrypted search">
            <p>
              Search runs over a full-text index inside the encrypted database, never at the
              provider. The first sync covers recent mail, then a second pass fetches older mail,
              and the interface says how complete the coverage is.
            </p>
          </Card>
          <Card icon={Gauge} title="Idle means idle">
            <p>
              IMAP IDLE or long, jittered polling, bounded queues and no busy loops. Footprint is
              measured, not assumed:{' '}
              <Out href={site.repo('docs/implementation-status.md#measurements')}>measurements</Out>
              .
            </p>
          </Card>
          <Card icon={Palette} title="Accessible by default">
            <p>
              Dark, OLED and light themes with several accents and two densities. Colour contrast is
              checked against WCAG 2.2 AA for every theme and accent in the test suite.
            </p>
          </Card>
        </div>
      </section>
    </div>
  );
}
