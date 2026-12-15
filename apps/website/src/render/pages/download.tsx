import { Copy, Terminal } from 'lucide-react';
import type { Ctx } from '../layout';
import { Icon, Out, PageHeader } from '../ui';

export const MAKE_TARGETS = ['setup', 'demo', 'desktop'] as const;

export function Download({ ctx }: { ctx: Ctx }) {
  const { site } = ctx;
  const { identity } = site;
  const name = identity.displayName;
  const release = site.changelog.latestRelease;
  const tap = new URL(identity.repositoryUrl).pathname.slice(1);
  const clone = `git clone ${release ? `--branch v${release.version} ` : ''}${identity.repositoryUrl}.git`;
  const dir = identity.repositoryUrl.split('/').at(-1) ?? identity.slug;
  return (
    <div className="container">
      <PageHeader eyebrow="macOS" title={`Install ${name}`}>
        <p>Apple Silicon · macOS 14 or later · Homebrew</p>
      </PageHeader>

      {release && (
        <p className="more">
          Version {release.version} for Mac
          <Out href={`${identity.repositoryUrl}/releases/tag/v${release.version}`}>
            Release notes and source
          </Out>
        </p>
      )}
      <section className="section install" aria-labelledby="mac-install">
        <div>
          <h2 id="mac-install" className="section__title">
            Install with Homebrew
          </h2>
          <p>
            Install the Xcode Command Line Tools and Homebrew, then run these commands in Terminal.
            Homebrew builds the app and sync server on your Mac.
          </p>
          <p className="install-note">
            Homebrew signs this build locally. Apple has not notarized it.
            {!release && ' There is no prebuilt download yet.'}
          </p>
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
          <strong>On this Mac</strong> at first launch to run the included server. See the{' '}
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
            <h3>Build the Mac app</h3>
            <p>
              From the source checkout, build and test the Mac app with its bundled sync engine.
            </p>
            <pre tabIndex={0} aria-label="Mac build commands">
              <code>{`${clone}\ncd ${dir}\nmake setup\nmake desktop`}</code>
            </pre>
            <p>
              <Out href={site.repo('docs/getting-started/desktop-app.md')}>Mac app guide</Out>
            </p>
          </div>
        </div>
      </section>
    </div>
  );
}
