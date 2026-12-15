import {
  Container,
  Download as DownloadIcon,
  Laptop,
  Network,
  Server,
  Smartphone,
  Copy,
  Terminal,
} from 'lucide-react';
import type { ReactNode } from 'react';
import type { Ctx } from '../layout';
import { Card, Icon, Out, PageHeader } from '../ui';

/** Make targets the page tells people to run; a test checks each exists in the Makefile. */
export const MAKE_TARGETS = ['setup', 'demo', 'server', 'desktop'] as const;

/** Guides written alongside features that may not be in every checkout yet. */
export const OPTIONAL_GUIDES = {
  container: 'docs/self-hosting/container.md',
  pwa: 'docs/getting-started/pwa.md',
} as const;

function Guide({ href, children }: { href: string | undefined; children: ReactNode }) {
  return href ? (
    <p className="card__link">
      <Out href={href}>{children}</Out>
    </p>
  ) : (
    <p className="card__link muted">Planned: no guide yet.</p>
  );
}

export function Download({ ctx }: { ctx: Ctx }) {
  const { site } = ctx;
  const { identity } = site;
  const name = identity.displayName;
  const release = site.changelog.latestRelease;
  const containerGuide = site.repoIfPresent(OPTIONAL_GUIDES.container);
  const pwaGuide = site.repoIfPresent(OPTIONAL_GUIDES.pwa);
  const tap = new URL(identity.repositoryUrl).pathname.slice(1);
  const clone = `git clone ${identity.repositoryUrl}.git`;
  const dir = identity.repositoryUrl.split('/').at(-1) ?? identity.slug;
  return (
    <div className="container">
      <PageHeader eyebrow={release ? 'Download' : 'Mac beta'} title={`Install ${name}`}>
        <p>Apple Silicon · macOS 14 or later · Homebrew</p>
      </PageHeader>

      {release ? (
        <section className="section" aria-labelledby="release">
          <h2 id="release" className="section__title">
            Latest release
          </h2>
          <p className="section__lede">
            Version {release.version}, released {release.date}. See the release on GitHub for the
            available files. <a href={ctx.href('releases/')}>What changed</a>.
          </p>
          <div className="actions">
            <a
              className="button button--primary out"
              href={`${identity.repositoryUrl}/releases/tag/v${release.version}`}
            >
              <Icon icon={DownloadIcon} size={16} />
              Latest release on GitHub
            </a>
          </div>
        </section>
      ) : null}
      <section className="section install" aria-labelledby="mac-install">
        <div>
          <h2 id="mac-install" className="section__title">
            Install with Homebrew
          </h2>
          <p>
            Install the Xcode Command Line Tools and Homebrew, then run these commands in Terminal.
            Homebrew builds the app and sync server on your Mac.
          </p>
          {!release && (
            <p className="beta-note">
              <strong>Use a test mailbox.</strong> Provider testing is still in progress. There is
              no prebuilt download yet.
            </p>
          )}
        </div>
        <div className="install__panel">
          <div className="terminal">
            <div className="terminal__bar">
              <span className="technical">
                <Icon icon={Terminal} size={16} />
                Terminal
              </span>
              <button type="button" id="copy-install" hidden>
                <Icon icon={Copy} size={14} />
                <span aria-live="polite">Copy commands</span>
              </button>
            </div>
            <pre id="install-commands" tabIndex={0} aria-label="Homebrew install commands">
              <code>{`brew tap ${tap} ${identity.repositoryUrl}.git\nif brew help trust >/dev/null 2>&1; then brew trust --formula ${tap}/${identity.slug}; fi\nbrew install ${tap}/${identity.slug}\n${identity.slug} --link\n${identity.slug}`}</code>
            </pre>
          </div>
          <p>
            Review the <Out href={site.repo(`Formula/${identity.slug}.rb`)}>Homebrew formula</Out>{' '}
            before running it. The second line limits trust to that formula on versions of Homebrew
            that support it.
          </p>
        </div>
      </section>
      <section aria-labelledby="launch" className="launch">
        <h2 id="launch" className="section__title">
          First launch
        </h2>
        <p>
          <code>{identity.slug} --link</code> adds a shortcut in your Applications folder. Choose{' '}
          <strong>This Mac</strong> at first launch to run the included server. See the{' '}
          <Out href={site.repo('docs/getting-started/desktop-app.md')}>desktop guide</Out> for
          updates and removal.
        </p>
      </section>

      <section className="section" aria-labelledby="build">
        <h2 id="build" className="section__title">
          Build from source
        </h2>
        <p className="section__lede">
          You need Git, the Rust toolchain from rustup (the version is pinned in the repository) and
          Node.js with Corepack. Platform notes and exact versions are in the{' '}
          <Out href={site.repo('docs/getting-started/quickstart.md')}>quickstart</Out>.
        </p>
        <div className="steps">
          <div className="step">
            <h3>Try the demo</h3>
            <p>
              Builds the interface and the server and runs them on synthetic demo data in a
              throwaway directory, on <code>127.0.0.1:8484</code>. The one-time setup code is
              printed in the terminal.
            </p>
            <pre tabIndex={0} aria-label="Demo commands">
              <code>{`${clone}\ncd ${dir}\nmake setup\nmake demo`}</code>
            </pre>
            <p>
              <Out href={site.repo('docs/getting-started/demo-mode.md')}>About demo mode</Out>
            </p>
          </div>
          <div className="step">
            <h3>Run your own server</h3>
            <p>
              A release build of the single <code>{identity.slug}-server</code> executable with the
              web interface embedded. It listens on loopback only until you choose otherwise.
            </p>
            <pre tabIndex={0} aria-label="Server commands">
              <code>{`make server\ntarget/release-dist/release/${identity.slug}-server init\ntarget/release-dist/release/${identity.slug}-server run`}</code>
            </pre>
            <p>
              <Out href={site.repo('docs/self-hosting/first-run.md')}>First run, step by step</Out>
            </p>
          </div>
        </div>
      </section>

      <section className="section" aria-labelledby="guides">
        <h2 id="guides" className="section__title">
          Install guides
        </h2>
        <div className="grid grid--2">
          <Card icon={Laptop} title="Mac app">
            <p>
              Homebrew builds the desktop app and bundled server on your Apple Silicon Mac. Open it
              from Finder or run <code>{identity.slug}</code>. The desktop guide also covers
              building it manually with <code>make desktop</code>.
            </p>
            <Guide href={site.repo('docs/getting-started/desktop-app.md')}>Desktop app guide</Guide>
          </Card>
          <Card icon={Server} title="Server on macOS or Linux">
            <p>
              Run <code>{identity.slug}-server</code> headless on an always-on machine you control.
              The Linux guide states exactly what has and has not been tested there.
            </p>
            <Guide href={site.repo('docs/self-hosting/server.md')}>Server guide</Guide>
            <Guide href={site.repo('docs/self-hosting/linux.md')}>Linux notes</Guide>
          </Card>
          <Card icon={Container} title="Container">
            {containerGuide ? (
              <p>
                Run the server in a container on a home server or NAS. The guide covers volumes for
                the data and keys, and what has been tested.
              </p>
            ) : (
              <p>
                A container image is planned and not built yet. Until then, run the binary directly.
              </p>
            )}
            <Guide href={containerGuide}>Container guide</Guide>
          </Card>
          <Card icon={Network} title="Remote access">
            <p>
              Reach your server from your other devices over a private network: Tailscale Serve,
              your own HTTPS reverse proxy or the built-in HTTPS listener. Never expose it to the
              internet.
            </p>
            <Guide href={site.repo('docs/self-hosting/remote-access.md')}>
              Remote access guide
            </Guide>
          </Card>
        </div>
      </section>

      <section className="section" aria-labelledby="pwa">
        <h2 id="pwa" className="section__title">
          On your phone
        </h2>
        <div className="grid grid--2">
          <Card icon={Smartphone} title="Install from your own server">
            {pwaGuide ? (
              <p>
                The mobile web app comes from your server, not from this website and not from an app
                store. Open your server’s private HTTPS address on the phone, sign in, and add it to
                the home screen as the guide describes.
              </p>
            ) : (
              <p>
                An installable mobile web app (PWA), served by your own server rather than by this
                website or an app store, is planned and not built yet.
              </p>
            )}
            <Guide href={pwaGuide}>Phone and tablet guide</Guide>
          </Card>
        </div>
      </section>
    </div>
  );
}
