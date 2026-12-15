import {
  ArrowRight,
  Command,
  Inbox,
  PenLine,
  ArrowUpRight,
  ArrowDownToLine,
  Server,
  Mail,
  Laptop,
} from 'lucide-react';
import type { Ctx } from '../layout';
import { Icon, Screenshot } from '../ui';

const views = [
  {
    shot: 'inbox',
    label: 'Inbox',
    icon: Inbox,
    description: 'Read across accounts and archive conversations with a single keystroke.',
  },
  {
    shot: 'palette',
    label: 'Commands',
    icon: Command,
    description:
      'Find an action in the command palette. Reply, snooze or archive a conversation without leaving the keyboard.',
  },
  {
    shot: 'composer',
    label: 'Compose',
    icon: PenLine,
    description:
      'Choose a sending account, schedule delivery or undo a send before the message leaves your machine.',
  },
] as const;

function Tour() {
  return (
    <section className="tour" aria-label="Product tour">
      <div className="container">
        <fieldset>
          <legend className="visually-hidden">Select a product view</legend>
          <div className="tour__bar">
            <span className="technical">Product tour</span>
            <div className="tour__switch">
              {views.map(({ shot, icon, label }, i) => (
                <label key={shot}>
                  <input
                    className="visually-hidden"
                    type="radio"
                    name="view"
                    value={shot}
                    defaultChecked={i === 0}
                  />
                  <Icon icon={icon} size={16} />
                  {label}
                </label>
              ))}
            </div>
            <span className="technical tour__demo">Demo data</span>
          </div>
          {views.map(({ shot, description }) => (
            <div className={`tour__panel tour__panel--${shot}`} key={shot}>
              <Screenshot
                shot={shot}
                className={shot === 'inbox' ? 'shot--hero' : undefined}
                sizes="(min-width: 1280px) 1160px, 92vw"
                caption={description}
              />
            </div>
          ))}
        </fieldset>
      </div>
    </section>
  );
}

function Envelope() {
  return (
    <div className="envelope" aria-hidden="true">
      <img
        src="/envelope.webp"
        width="1360"
        height="1100"
        alt=""
        loading="lazy"
        fetchPriority="high"
      />
      <svg viewBox="0 0 680 550" fill="none" stroke="currentColor" strokeWidth=".8">
        <g strokeDasharray="3 5">
          <path d="M53 134V414 M627 122V396 M281 331V529 M399 6V40" />
          <path d="M8 209L53 190 M399 40L465 11 M627 175L679 206 M281 505L210 536" />
        </g>
        <path d="M46 134h14m-7-7v14 M620 396h14m-7-7v14 M46 414h14m-7-7v14 M620 122h14m-7-7v14" />
        <path d="M114 110h64l58 47 M453 355l72 76h62" />
        <g className="envelope__nodes" stroke="none">
          <rect x="233" y="154" width="6" height="6" />
          <rect x="450" y="352" width="6" height="6" />
        </g>
      </svg>
      <span className="technical envelope__mail">01 / Mail</span>
      <span className="technical envelope__store">02 / Storage</span>
    </div>
  );
}

export function Home({ ctx }: { ctx: Ctx }) {
  const { site, href } = ctx;
  const name = site.identity.displayName;
  const release = site.changelog.latestRelease;
  return (
    <>
      <section className="hero">
        <div className="container hero__inner">
          <div className="hero__copy">
            <a className="eyebrow" href={href('releases/')}>
              {release ? `Release ${release.version ?? ''}` : 'macOS beta'} <span>/</span> Open
              source
            </a>
            <h1>
              Your inbox.
              <br />
              Your machine.
            </h1>
            <p className="hero__lede">
              {name} is a private email client for Mac. Search across accounts and keep an encrypted
              copy of your mail on your own hardware.
            </p>
            <div className="actions">
              <a className="button button--primary" href={href('download/')}>
                <Icon icon={ArrowDownToLine} size={17} />
                Install on Mac
              </a>
              <a className="button" href={site.identity.repositoryUrl}>
                View on GitHub <Icon icon={ArrowUpRight} size={16} />
              </a>
            </div>
          </div>
          <Envelope />
        </div>
      </section>
      <Tour />
      <section className="container architecture" aria-labelledby="privacy">
        <div className="architecture__intro">
          <p className="eyebrow">Architecture</p>
          <h2 id="privacy">Where your mail lives.</h2>
          <p>
            Your provider delivers the mail. {name} syncs an encrypted copy directly to hardware you
            own. There’s no {name} account or relay in between.
          </p>
          <a className="text-link" href={href('security/')}>
            Explore security <Icon icon={ArrowRight} size={16} />
          </a>
        </div>
        <ol>
          <li>
            <Icon icon={Mail} />
            <div>
              <h3>Your provider</h3>
              <p>
                Keep your address. Connect through the Gmail API, Microsoft Graph or IMAP and SMTP.
              </p>
              <a href={href('providers/')}>Check provider support</a>
            </div>
          </li>
          <li>
            <Icon icon={Server} />
            <div>
              <h3>Your sync engine</h3>
              <p>
                Run it inside the Mac app or on your own server. Search runs against an encrypted
                local index.
              </p>
            </div>
          </li>
          <li>
            <Icon icon={Laptop} />
            <div>
              <h3>Your devices</h3>
              <p>
                Work on your Mac, or connect other devices over your private network. Remote access
                is off by default.
              </p>
            </div>
          </li>
        </ol>
      </section>
      <section className="cta">
        <div className="container">
          <div>
            <p className="eyebrow">Apple Silicon / macOS 14+</p>
            <h2>Try {name} on your Mac.</h2>
            {!release && (
              <p>
                Use a test mailbox during the beta. We’ve tested syncing with simulated providers so
                far.
              </p>
            )}
          </div>
          <div className="actions">
            <a className="button button--primary" href={href('download/')}>
              Install with Homebrew <Icon icon={ArrowRight} size={16} />
            </a>
            <a className="text-link" href={href('download/#build')}>
              Run the demo <Icon icon={ArrowRight} size={16} />
            </a>
          </div>
        </div>
      </section>
    </>
  );
}
