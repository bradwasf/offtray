import {
  ArrowRight,
  Command,
  Database,
  HardDrive,
  ImageOff,
  KeyRound,
  Laptop,
  Mail,
  MonitorSmartphone,
  Network,
  Server,
  ShieldCheck,
  TriangleAlert,
  Undo2,
} from 'lucide-react';
import type { Ctx } from '../layout';
import { Callout, Card, Icon, Out, Screenshot } from '../ui';

export function Home({ ctx }: { ctx: Ctx }) {
  const { site, href } = ctx;
  const name = site.identity.displayName;
  const release = site.changelog.latestRelease;
  return (
    <>
      <section className="hero">
        <div className="container hero__inner">
          <p className="eyebrow">
            {release ? `Release ${release.version ?? ''}` : 'Pre-release'} · open source ·
            self-hosted
          </p>
          <h1 className="hero__title">
            Own the client.
            <br />
            Own the data.
            <br />
            <span className="hero__accent">Keep your providers.</span>
          </h1>
          <p className="hero__lede">
            {name} is a private email client and sync engine that you host yourself. One small
            server syncs the mail accounts you already have into an encrypted store on a machine you
            control, and serves a fast, keyboard-first interface to your own devices. No {name}{' '}
            account, no relay, no telemetry.
          </p>
          <div className="actions">
            <a className="button button--primary" href={href('download/')}>
              Get started
              <Icon icon={ArrowRight} size={16} />
            </a>
            <a className="button" href={href('security/')}>
              How it protects your mail
            </a>
            <Out className="button button--quiet" href={site.identity.repositoryUrl}>
              Source on GitHub
            </Out>
          </div>
          {release ? null : (
            <Callout
              icon={TriangleAlert}
              tone="warning"
              title="Pre-release: not ready for daily use"
            >
              <p>
                There are no downloads yet, and nothing has been tested against a live mail
                provider. You can build it from source and try it on synthetic demo data today.{' '}
                <Out href={site.repo('docs/implementation-status.md')}>What works today</Out>
              </p>
            </Callout>
          )}
        </div>
        <div className="container container--wide">
          <Screenshot
            shot="inbox"
            className="shot--hero"
            caption="The inbox with a conversation open. All screenshots use built-in synthetic demo data."
          />
        </div>
      </section>

      <section className="section" aria-labelledby="pillars">
        <div className="container">
          <h2 id="pillars" className="section__title">
            Three things you keep
          </h2>
          <div className="grid grid--3">
            <Card icon={Laptop} title="Own the client">
              <p>
                Open source under {ctx.license}, built and run by you. One standalone server
                executable with the interface embedded, and an optional macOS app around it. No
                vendor account and no OAuth broker in the middle.
              </p>
            </Card>
            <Card icon={HardDrive} title="Own the data">
              <p>
                Mail is synced into an encrypted SQLCipher database and an AES-256-GCM attachment
                store on your machine. The keys live in the macOS Keychain or in key files kept
                apart from the data.
              </p>
            </Card>
            <Card icon={Mail} title="Keep your providers">
              <p>
                Your mail stays with Gmail, iCloud, Fastmail or any IMAP and SMTP host. {name} is a
                client: it never receives mail for a domain, and it never deletes to stand in for a
                feature a provider lacks.
              </p>
            </Card>
          </div>
        </div>
      </section>

      <section className="section section--alt" aria-labelledby="hosting">
        <div className="container">
          <h2 id="hosting" className="section__title">
            Bring your own hosting
          </h2>
          <p className="section__lede">
            The project never runs a server for you. The software is one binary; where it runs is
            your choice, and your devices reach it at an address you choose.
          </p>
          <div
            className="flow"
            role="img"
            aria-label={`Mail providers connect over outbound TLS to your ${name} server, which your own devices reach over loopback or a private network.`}
          >
            <div className="flow__node">
              <Icon icon={Mail} size={20} />
              <span className="flow__label">Your mail providers</span>
              <span className="flow__meta">IMAP + SMTP, Gmail API</span>
            </div>
            <div className="flow__edge">
              <span>outbound TLS, hybrid post-quantum where offered</span>
            </div>
            <div className="flow__node flow__node--core">
              <Icon icon={Server} size={20} />
              <span className="flow__label">Your {name} server</span>
              <span className="flow__meta">sync engine, encrypted store, web UI</span>
            </div>
            <div className="flow__edge">
              <span>loopback or your private network</span>
            </div>
            <div className="flow__node">
              <Icon icon={MonitorSmartphone} size={20} />
              <span className="flow__label">Your devices</span>
              <span className="flow__meta">desktop app, browsers</span>
            </div>
          </div>
          <div className="grid grid--3">
            <Card icon={Laptop} title="On your Mac">
              <p>
                The desktop app starts the server in the background and shows its interface. Mail
                syncs while the Mac is on and you are logged in.
              </p>
            </Card>
            <Card icon={Server} title="On a machine you control">
              <p>
                Run the server headless on a Mac mini, a home server or a NAS so mail syncs around
                the clock; use it from a browser or from the desktop app.
              </p>
            </Card>
            <Card icon={Network} title="Reached privately">
              <p>
                Remote access is opt-in and private-network only: Tailscale Serve, your own HTTPS
                reverse proxy, or the built-in HTTPS listener. Never an open port on the internet.
              </p>
            </Card>
          </div>
        </div>
      </section>

      <section className="section" aria-labelledby="highlights">
        <div className="container">
          <h2 id="highlights" className="section__title">
            Built to be calm, fast and careful
          </h2>
          <div className="grid grid--2">
            <Card icon={Command} title="Keyboard first">
              <p>
                A command palette and single-key shortcuts for every action. Done archives at the
                provider; nothing is deleted.
              </p>
            </Card>
            <Card icon={ImageOff} title="Hostile mail stays harmless">
              <p>
                HTML is sanitized on the server and shown in a sandboxed frame with no scripts.
                Remote images load only when you ask, per message.
              </p>
            </Card>
            <Card icon={Undo2} title="Mistakes you can take back">
              <p>
                A durable outbox with Undo for actions and Undo Send. A send whose outcome is
                uncertain is never retried automatically.
              </p>
            </Card>
            <Card icon={KeyRound} title="No default password">
              <p>
                A new server is claimed with a one-time code shown only on its own console. Devices
                sign in with passkeys, pairing codes or recovery codes.
              </p>
            </Card>
            <Card icon={Database} title="Local search">
              <p>
                Search runs over an encrypted full-text index on your server, and says how much of
                your mail it covers so far.
              </p>
            </Card>
            <Card icon={ShieldCheck} title="Nothing phones home">
              <p>
                No analytics, no crash upload, no update checks. Every network destination the
                server uses is documented.
              </p>
            </Card>
          </div>
          <p className="more">
            <a href={href('features/')}>
              All features
              <Icon icon={ArrowRight} size={16} />
            </a>
          </p>
        </div>
      </section>

      <section className="section section--alt" aria-labelledby="next">
        <div className="container cta">
          <h2 id="next" className="section__title">
            Try it on synthetic mail first
          </h2>
          <p className="section__lede">
            The demo runs the real server, schema, sync engine and interface against a built-in mock
            provider with invented mail. No account, no secrets, nothing real touched.
          </p>
          <div className="actions actions--center">
            <a className="button button--primary" href={href('download/#build')}>
              Build and run the demo
            </a>
            <a className="button" href={href('providers/')}>
              Check your provider
            </a>
          </div>
        </div>
      </section>
    </>
  );
}
