import { Button, SegmentedControl } from '@offtray/ui';
import { BellRing, CircleCheck, CloudOff, Lock, Smartphone } from 'lucide-react';
import { type ReactNode, useEffect, useState } from 'react';
import { PRODUCT_NAME } from '../../app/identity';
import { isLoopbackHost } from '../../lib/origins';
import { promptInstall, useInstall } from '../../pwa/install';
import { setUi } from '../../state/app';
import { Note } from '../setup/shared';

type Platform = 'ios' | 'mac-safari' | 'mac-chrome';

/** Whether a service worker controls this page: the app then opens without the server. */
function useOfflineShell(): boolean {
  const [on, setOn] = useState(
    () => typeof navigator !== 'undefined' && !!navigator.serviceWorker?.controller,
  );
  useEffect(() => {
    const sw = navigator.serviceWorker;
    if (!sw) return;
    const update = () => setOn(!!sw.controller);
    sw.addEventListener('controllerchange', update);
    return () => sw.removeEventListener('controllerchange', update);
  }, []);
  return on;
}

function Steps({ children }: { children: ReactNode }) {
  return <ol className="guide-steps">{children}</ol>;
}

/**
 * Settings › Install on your devices: how to add the app to the Home Screen
 * or the Dock, what that needs (HTTPS), and what it can't do.
 */
export function InstallSection() {
  const install = useInstall();
  const offline = useOfflineShell();
  const [platform, setPlatform] = useState<Platform>('ios');
  const https = location.protocol === 'https:';
  const loopback = isLoopbackHost(location.hostname);
  const origin = <code className="inline-code">{location.origin}</code>;

  return (
    <section className="settings__section" aria-labelledby="install-title">
      <h2 className="settings__h2" id="install-title">
        Install on your devices
      </h2>
      <p className="settings__lead">
        Add {PRODUCT_NAME} to the Home Screen of your iPhone or iPad, or to the Dock of your Mac. It
        opens in its own window, like an app, from this server. Nothing is downloaded from anywhere
        else.
      </p>

      <div className="install-status">
        {install.standalone || install.installed ? (
          <Note tone="success" icon={<CircleCheck />}>
            {install.standalone
              ? `You’re using the installed ${PRODUCT_NAME} app.`
              : `${PRODUCT_NAME} was installed. Open it from your Home Screen, Dock or app list.`}
          </Note>
        ) : https ? (
          <Note tone="info" icon={<Smartphone />}>
            This address can be installed: {origin}.
          </Note>
        ) : loopback ? (
          <Note tone="info" icon={<Lock />}>
            This is the server’s own local address ({origin}). On your other devices, open its HTTPS
            address instead: browsers install apps only from HTTPS.
          </Note>
        ) : (
          <Note tone="warning" icon={<Lock />}>
            Installing needs HTTPS. This page was opened at {origin}, which browsers don’t install
            from. Reach the server over HTTPS, for example with Tailscale Serve, and open that
            address.{' '}
            <Button size="sm" variant="ghost" onClick={() => setUi({ settings: 'hosting' })}>
              Set up HTTPS access
            </Button>
          </Note>
        )}
        {install.promptable ? (
          <Button variant="primary" onClick={() => void promptInstall()}>
            Install {PRODUCT_NAME}…
          </Button>
        ) : null}
      </div>

      <div className="guide">
        <SegmentedControl<Platform>
          label="Device"
          value={platform}
          onChange={setPlatform}
          options={[
            { value: 'ios', label: 'iPhone and iPad' },
            { value: 'mac-safari', label: 'Mac · Safari' },
            { value: 'mac-chrome', label: 'Mac · Chrome' },
          ]}
        />
        <div className="guide__panel" aria-live="polite">
          {platform === 'ios' ? (
            <>
              <Steps>
                <li>Open the server’s HTTPS address in Safari.</li>
                <li>
                  Tap <strong>Share</strong> (the square with an arrow), then{' '}
                  <strong>Add to Home Screen</strong>. Scroll the list if you don’t see it.
                </li>
                <li>
                  Leave <strong>Open as Web App</strong> on, and tap <strong>Add</strong>.
                </li>
                <li>
                  Open {PRODUCT_NAME} from the Home Screen and sign in once there, with a passkey or
                  a pairing code: the Home Screen app keeps its own sign-in, separate from Safari.
                </li>
              </Steps>
              <Note tone="info" icon={<BellRing />}>
                On iPhone and iPad, notifications work only in the app added to the Home Screen, not
                in a Safari tab.
              </Note>
            </>
          ) : null}
          {platform === 'mac-safari' ? (
            <Steps>
              <li>Open the server’s HTTPS address in Safari.</li>
              <li>
                Choose <strong>File › Add to Dock</strong> (or Share › Add to Dock), then{' '}
                <strong>Add</strong>.
              </li>
              <li>Open {PRODUCT_NAME} from the Dock and sign in once there.</li>
            </Steps>
          ) : null}
          {platform === 'mac-chrome' ? (
            <Steps>
              <li>Open the server’s HTTPS address in Chrome (or Edge).</li>
              <li>
                Click the install icon at the right of the address bar, or choose{' '}
                <strong>⋮ › Cast, save and share › Install page as app</strong>.
              </li>
              <li>{PRODUCT_NAME} opens in its own window and appears in Launchpad.</li>
            </Steps>
          ) : null}
        </div>
      </div>

      <h3 className="settings__h3">What the installed app can’t do</h3>
      <ul className="destinations">
        <li>
          <strong>No mail offline.</strong> Mail is never stored on the device for offline reading.
          When the server can’t be reached, the app still opens and says so; mail appears again when
          the connection is back. A message you are writing stays open meanwhile, but isn’t saved
          until then.
        </li>
        <li>
          <strong>Stored files can be cleared.</strong> The device may remove the app’s stored files
          when it runs low on space; they are loaded again from the server the next time.
        </li>
        <li>
          <strong>Updates come from the server.</strong> When the server is updated, the app offers
          to reload.
        </li>
      </ul>
      <p className="settings__fine">
        <CloudOff aria-hidden="true" className="seg-icon" />{' '}
        {offline
          ? 'Opening without a connection is set up in this browser.'
          : 'Opening without a connection is not set up in this browser (it needs HTTPS or the server’s own local address).'}
      </p>
    </section>
  );
}
