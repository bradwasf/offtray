import { Banner, Button, Spinner, Switch } from '@offtray/ui';
import { HardDrive, KeyRound, Network, Power } from 'lucide-react';
import { useState } from 'react';
import { toCmdError } from '../api';
import { Page, Steps, useBackend, type StepState } from '../components';
import type { CmdError, HostStatus, SetupState } from '../types';

function progress(
  started: boolean,
  host: HostStatus | null,
): { label: string; state: StepState }[] {
  const failed = host?.state === 'crashed';
  const s = host?.state;
  const keys: StepState = !started
    ? 'pending'
    : s && s !== 'stopped' && s !== 'idle'
      ? 'done'
      : 'active';
  const server: StepState = failed
    ? 'failed'
    : s === 'running'
      ? 'done'
      : s === 'starting' || s === 'restarting'
        ? 'active'
        : 'pending';
  const session: StepState = host?.sessionReady ? 'done' : s === 'running' ? 'active' : 'pending';
  return [
    { label: 'Create encryption keys in your Keychain', state: keys },
    { label: 'Start your server', state: server },
    { label: 'Sign this Mac in', state: session },
  ];
}

export function LocalSetup({ state }: { state: SetupState }) {
  const backend = useBackend();
  const [busy, setBusy] = useState(false);
  const [started, setStarted] = useState(false);
  const [error, setError] = useState<CmdError | null>(null);
  const host = state.host;
  const name = state.identity.name;

  const start = async () => {
    setBusy(true);
    setError(null);
    try {
      await backend.createLocal();
      setStarted(true);
    } catch (e) {
      setError(toCmdError(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Page
      title="Run your server on this Mac"
      lead={`This Mac becomes your private ${name} server.`}
    >
      <ul className="facts">
        <li>
          <Power size={18} aria-hidden="true" />
          <span>
            <strong>It syncs while this Mac is on</strong> and you are logged in. Close the window
            and it keeps running in the menu bar.
          </span>
        </li>
        <li>
          <HardDrive size={18} aria-hidden="true" />
          <span>
            <strong>Your data stays here, encrypted.</strong> Mail is copied from your providers
            into an encrypted store on this Mac; nothing goes to us.
          </span>
        </li>
        <li>
          <KeyRound size={18} aria-hidden="true" />
          <span>
            <strong>The keys live in your Keychain,</strong> on this Mac only. They are never
            written anywhere else.
          </span>
        </li>
        <li>
          <Network size={18} aria-hidden="true" />
          <span>
            <strong>Your other devices can connect later</strong> over a private network such as
            Tailscale. Nothing is reachable from outside until you set that up.
          </span>
        </li>
      </ul>

      {!started ? (
        <>
          <div className="inline-setting">
            <Switch
              checked={state.settings.demo}
              onCheckedChange={(v) => void backend.updateSettings({ demo: v })}
              label="Start with demo data"
              description="Explore with synthetic mail first. You can switch to your real accounts in Settings."
            />
          </div>
          <div className="actions">
            <Button variant="primary" onClick={() => void start()} disabled={busy} aria-busy={busy}>
              {busy ? <Spinner size={13} /> : null}
              Create keys and start the server
            </Button>
          </div>
        </>
      ) : (
        <div className="progress" aria-live="polite">
          <Steps steps={progress(started, host)} />
          {host?.sessionReady ? <p className="muted">Opening {name}…</p> : null}
        </div>
      )}

      {error ? (
        <Banner tone="danger" role="alert">
          <strong>{name} could not start the server.</strong> {error.message}
        </Banner>
      ) : null}
      {host?.state === 'crashed' && host.failure ? (
        <Banner
          tone="danger"
          role="alert"
          actions={
            <>
              <Button size="sm" onClick={() => void backend.host('start')}>
                Retry
              </Button>
              <Button size="sm" variant="ghost" onClick={() => void backend.showLogs()}>
                Show Logs
              </Button>
            </>
          }
        >
          <strong>{host.failure.title}.</strong> {host.failure.message}
        </Banner>
      ) : null}
    </Page>
  );
}
