import { Button } from '@offtray/ui';
import { BookOpen, Container, Laptop, Server, Shield } from 'lucide-react';
import { CopyCommand, Page, useBackend } from '../components';
import type { Route, SetupState } from '../types';

export function Guide({ state, go }: { state: SetupState; go: (r: Route) => void }) {
  const backend = useBackend();
  const name = state.identity.name;
  const hasLocal = state.connections.some((c) => c.kind === 'local');
  return (
    <Page
      title="You don't need a server yet"
      lead={`${name} runs one private server for you, on a machine you control. Pick where; you can move later.`}
      wide
    >
      <ol className="guide">
        <li className="guide__item">
          <span className="guide__icon" aria-hidden="true">
            <Laptop size={18} />
          </span>
          <div className="guide__body">
            <h2>This Mac</h2>
            <p>
              Nothing to install. Syncs while this Mac is on and you are logged in. Good for one
              computer, or to try {name}.
            </p>
            {!hasLocal ? (
              <Button size="sm" variant="primary" onClick={() => go('local')}>
                Use this Mac
              </Button>
            ) : null}
          </div>
        </li>

        <li className="guide__item">
          <span className="guide__icon" aria-hidden="true">
            <Server size={18} />
          </span>
          <div className="guide__body">
            <h2>
              An always-on computer <span className="tag">In development</span>
            </h2>
            <p>
              A Mac mini, a home server or a NAS runs the standalone <code>offtray-server</code>{' '}
              binary, so mail syncs around the clock. One executable, no container needed. The first
              standalone release is still being built; these are its commands:
            </p>
            <CopyCommand command="offtray-server init" label="create the data folder and keys" />
            <CopyCommand
              command="offtray-server run"
              label="run the server (loopback only by default)"
            />
            <p className="muted">
              At first run the server prints a one-time setup code on its own console. You enter it
              once, on your first device.
            </p>
          </div>
        </li>

        <li className="guide__item">
          <span className="guide__icon" aria-hidden="true">
            <Shield size={18} />
          </span>
          <div className="guide__body">
            <h2>Reach it privately</h2>
            <p>
              <strong>Tailscale Serve (recommended).</strong> Your devices reach the server over
              your private tailnet, with a trusted HTTPS certificate and nothing exposed to the
              internet. On the server:
            </p>
            <CopyCommand
              command="tailscale serve --bg <port>"
              label="publish the server's local port on your tailnet"
            />
            <p className="muted">
              Replace <code>&lt;port&gt;</code> with the port <code>offtray-server</code> listens
              on, then register the <code>https://…ts.net</code> address in the server’s settings.
            </p>
            <p>
              <strong>Or your own HTTPS.</strong> Your reverse proxy, or the server’s built-in TLS
              listener with your certificate. Never expose it over plain HTTP.
            </p>
          </div>
        </li>

        <li className="guide__item guide__item--planned">
          <span className="guide__icon" aria-hidden="true">
            <Container size={18} />
          </span>
          <div className="guide__body">
            <h2>
              Container image <span className="tag">Planned</span>
            </h2>
            <p>Not available yet. The standalone binary needs no container.</p>
          </div>
        </li>
      </ol>

      <div className="actions actions--split">
        <Button
          variant="ghost"
          icon={<BookOpen size={14} />}
          onClick={() => void backend.openDocs('remote-access')}
        >
          Read: docs/architecture/ARCHITECTURE.md · Remote access
        </Button>
        <Button onClick={() => go('remote')}>I have a server address</Button>
      </div>
    </Page>
  );
}
