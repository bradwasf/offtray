import { Button } from '@offtray/ui';
import { BookOpen, Container, Laptop, Server, Shield } from 'lucide-react';
import { useState } from 'react';
import { CopyCommand, Page, useBackend } from '../components';
import type { DocsTopic, Route, SetupState } from '../types';

function GuideLink({ topic, label }: { topic: DocsTopic; label: string }) {
  const backend = useBackend();
  const [failed, setFailed] = useState(false);
  const open = async () => {
    const opened = await backend.openDocs(topic).catch(() => false);
    setFailed(!opened);
  };
  return (
    <>
      <Button size="sm" variant="ghost" icon={<BookOpen size={14} />} onClick={() => void open()}>
        {label}
      </Button>
      {failed ? (
        <p role="alert">Could not open the guide. Check your default browser and try again.</p>
      ) : null}
    </>
  );
}

export function Guide({ state, go }: { state: SetupState; go: (r: Route) => void }) {
  const name = state.identity.name;
  const hasLocal = state.connections.some((c) => c.kind === 'local');
  return (
    <Page
      title="Where to run your server"
      lead={`${name} uses one server on a machine you control. You can start on this Mac or connect to another computer.`}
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
              The app includes the server. Mail syncs while this Mac is awake and {name} is running.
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
            <h2>An always-on computer</h2>
            <p>
              For round-the-clock sync, install the standalone server from source on a Mac or Linux
              host. After installation, create the encrypted store once and start the server.
            </p>
            <GuideLink topic="server" label="Server installation guide" />
            <CopyCommand command="offtray-server init" label="create the data folder and keys" />
            <CopyCommand command="offtray-server run" label="run the server on this host" />
            <p className="muted">
              Look for the one-time setup code in the terminal or, when running as a service, in{' '}
              <code>setup-code.txt</code> in the data folder.
            </p>
          </div>
        </li>

        <li className="guide__item">
          <span className="guide__icon" aria-hidden="true">
            <Container size={18} />
          </span>
          <div className="guide__body">
            <h2>Docker Compose</h2>
            <p>
              On Linux, build the image from the project source. The Compose guide covers key
              storage, startup and testing on your host.
            </p>
            <GuideLink topic="container" label="Container setup guide" />
          </div>
        </li>

        <li className="guide__item">
          <span className="guide__icon" aria-hidden="true">
            <Shield size={18} />
          </span>
          <div className="guide__body">
            <h2>Reach it privately</h2>
            <p>
              Use Tailscale Serve or your own private HTTPS connection. If the server uses its
              default port, run this command on the server machine with Tailscale installed.
            </p>
            <CopyCommand
              command="tailscale serve --bg http://127.0.0.1:8484"
              label="share the default local port with your tailnet"
            />
            <p>
              Register the exact HTTPS address in Settings › Hosting. Keep the server off the public
              internet.
            </p>
            <GuideLink topic="remote-access" label="Private access guide" />
          </div>
        </li>
      </ol>

      <div className="actions">
        <Button onClick={() => go('remote')}>I have a server address</Button>
      </div>
    </Page>
  );
}
