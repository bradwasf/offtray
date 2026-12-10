import {
  Container,
  Download as DownloadIcon,
  Laptop,
  Network,
  Server,
  Smartphone,
  TriangleAlert,
} from 'lucide-react';
import type { ReactNode } from 'react';
import type { Ctx } from '../layout';
import { Callout, Card, Icon, Out, PageHeader } from '../ui';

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
  const clone = `git clone ${identity.repositoryUrl}.git`;
  const dir = identity.repositoryUrl.split('/').at(-1) ?? identity.slug;
  return (
    <div className="container">
      <PageHeader
        eyebrow="Download"
        title={release ? `Get ${name}` : `Get ${name}: build it from source`}
      >
        <p>
          {name} runs on hardware you control. This website only points you to the source and the
          releases on GitHub; it never hosts or sees your server.
        </p>
      </PageHeader>

      {release ? (
        <section className="section" aria-labelledby="release">
          <h2 id="release" className="section__title">
            Latest release
          </h2>
          <p className="section__lede">
            Version {release.version}, released {release.date}. Binaries, checksums and signatures
            are attached to the release on GitHub. <a href={ctx.href('releases/')}>What changed</a>.
          </p>
          <div className="actions">
            <a
              className="button button--primary out"
              href={`${identity.repositoryUrl}/releases/latest`}
            >
              <Icon icon={DownloadIcon} size={16} />
              Latest release on GitHub
            </a>
          </div>
        </section>
      ) : (
        <Callout icon={TriangleAlert} tone="warning" title="There is no release yet">
          <p>
            No binaries, no installers, no app downloads: every build of {name} today is one you
            make yourself from source. The desktop app exists only as an ad hoc signed local
            development build, because the project has no Apple Developer ID yet. When the first
            release is published it will be on GitHub Releases and linked here.
          </p>
        </Callout>
      )}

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
            <h3>1. Try the demo, no secrets</h3>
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
            <h3>2. Run your own server</h3>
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
              The desktop app runs the server on your Mac or connects to one you host. Build it with{' '}
              <code>make desktop</code> on an Apple Silicon Mac; the result is a local development
              build that runs on the Mac that built it.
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
