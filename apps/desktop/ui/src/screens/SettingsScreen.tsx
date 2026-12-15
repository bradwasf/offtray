import { Banner, Button, Switch } from '@offtray/ui';
import { FolderOpen, RotateCw, ScrollText } from 'lucide-react';
import { useEffect, useState } from 'react';
import { toCmdError } from '../api';
import { Dialog, Page, Row, Section, StatusPill, useBackend } from '../components';
import type { CmdError, LoginItem, SetupState } from '../types';

export function uptime(startedAt: number | null, now: number): string {
  if (!startedAt) return '—';
  const s = Math.max(0, Math.floor((now - startedAt) / 1000));
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (d > 0) return `${d} d ${h} h`;
  if (h > 0) return `${h} h ${m} min`;
  if (m > 0) return `${m} min`;
  return 'less than a minute';
}

const LOGIN_HINTS: Record<LoginItem, string> = {
  enabled: 'Starts when you log in.',
  disabled: 'Start it yourself.',
  requires_approval: 'Waiting for your approval in System Settings › General › Login Items.',
  unavailable: 'macOS could not register this copy of the app as a login item.',
};

export function SettingsScreen({ state }: { state: SetupState }) {
  const backend = useBackend();
  const name = state.identity.name;
  const host = state.host;
  const hasLocal = state.connections.some((c) => c.kind === 'local');
  const [error, setError] = useState<CmdError | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());

  // Uptime: refresh once a minute while this screen is open (and only then).
  useEffect(() => {
    if (!host?.startedAt) return;
    const t = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(t);
  }, [host?.startedAt]);

  const attempt = async (fn: () => Promise<unknown>) => {
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(toCmdError(e));
    }
  };

  const running =
    host?.state === 'running' || host?.state === 'starting' || host?.state === 'restarting';

  return (
    <Page title="Settings" lead={`How ${name} runs on this Mac.`}>
      {error ? (
        <Banner tone="danger" role="alert">
          {error.message}
        </Banner>
      ) : null}
      {note ? (
        <Banner tone="success" role="status">
          {note}
        </Banner>
      ) : null}

      {hasLocal ? (
        <Section
          title="Server on this Mac"
          aside={
            <div className="section__actions">
              {running ? (
                <>
                  <Button
                    size="sm"
                    icon={<RotateCw size={13} />}
                    onClick={() => void attempt(() => backend.host('restart'))}
                  >
                    Restart
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => void attempt(() => backend.host('stop'))}
                  >
                    Stop
                  </Button>
                </>
              ) : (
                <Button
                  size="sm"
                  variant="primary"
                  onClick={() => void attempt(() => backend.host('start'))}
                >
                  Start
                </Button>
              )}
            </div>
          }
        >
          <Row label="Status">
            <StatusPill status={host} />
          </Row>
          {host?.state === 'running' && host.activity && host.activity !== 'idle' ? (
            <Row label="Activity">
              {host.activity === 'syncing' ? 'Syncing' : 'An account needs attention'}
            </Row>
          ) : null}
          {host?.failure ? (
            <Row label="Last error">
              <span className="row__wrap">
                {host.failure.title}. {host.failure.message}
              </span>
            </Row>
          ) : null}
          <Row label="Address" hint="Only this Mac can reach it.">
            <code>{host?.origin ?? '—'}</code>
          </Row>
          <Row label="Version">{host?.serverVersion ?? '—'}</Row>
          <Row label="Running for">
            {host?.state === 'running' ? uptime(host.startedAt, now) : '—'}
          </Row>
          <Row label="Data" hint="Encrypted. Keys in your Keychain.">
            <div className="row__buttons">
              <Button
                size="sm"
                variant="ghost"
                icon={<FolderOpen size={13} />}
                onClick={() => void backend.revealData()}
              >
                Show in Finder
              </Button>
              <Button
                size="sm"
                variant="ghost"
                icon={<ScrollText size={13} />}
                onClick={() => void backend.showLogs()}
              >
                Show Logs
              </Button>
            </div>
          </Row>
        </Section>
      ) : null}

      <Section title="Behaviour">
        {hasLocal ? (
          <Switch
            checked={state.settings.keepRunningInBackground}
            onCheckedChange={(v) =>
              void attempt(() => backend.updateSettings({ keepRunningInBackground: v }))
            }
            label="Keep the server running when the window is closed"
            description={`${name} stays in the menu bar and keeps syncing. Quit from the menu bar to stop it.`}
          />
        ) : null}
        <Switch
          checked={state.loginItem === 'enabled' || state.loginItem === 'requires_approval'}
          disabled={state.loginItem === 'unavailable'}
          onCheckedChange={(v) => void attempt(() => backend.setLoginItem(v))}
          label="Open at login"
          description={LOGIN_HINTS[state.loginItem]}
        />
        {hasLocal ? (
          <Switch
            checked={state.settings.demo}
            onCheckedChange={(v) =>
              void attempt(async () => {
                await backend.updateSettings({ demo: v });
                setNote('Demo data applies after the next server restart.');
              })
            }
            label="Demo data"
            description="Run the server on synthetic mail instead of your accounts. Takes effect at the next restart."
          />
        ) : null}
      </Section>

      {hasLocal ? (
        <Section title="Uninstall">
          <Row
            label="Stop the server and remove the login item"
            hint={`Quit ${name} before uninstalling. Your encrypted data is kept.`}
          >
            <Button
              size="sm"
              onClick={() =>
                void attempt(async () => {
                  await backend.uninstallStop();
                  setNote(
                    `The server is stopped and ${name} no longer opens at login. Quit the app, then uninstall with Homebrew or move a manual installation to the Trash.`,
                  );
                })
              }
            >
              Stop and unregister
            </Button>
          </Row>
          <Row
            label="Delete local data"
            hint="Encrypted mail store, keys and stored account passwords on this Mac."
          >
            <Button size="sm" variant="danger" onClick={() => setConfirmDelete(true)}>
              Delete…
            </Button>
          </Row>
        </Section>
      ) : null}

      <p className="footnote">
        {name} {state.identity.version} · API {state.identity.apiVersion}
        {state.identity.developmentBuild
          ? ' · Built from source · Signed locally without Apple notarization'
          : ''}
      </p>

      {confirmDelete ? (
        <Dialog
          tone="danger"
          title="Delete the local data permanently?"
          onClose={() => setConfirmDelete(false)}
          actions={
            <>
              <Button variant="ghost" onClick={() => setConfirmDelete(false)} data-autofocus>
                Cancel
              </Button>
              <Button
                variant="danger"
                onClick={() =>
                  void attempt(async () => {
                    setConfirmDelete(false);
                    await backend.deleteLocalData();
                    setNote('The local data was deleted.');
                  })
                }
              >
                Delete permanently
              </Button>
            </>
          }
        >
          <p>
            The server stops. The encrypted mail store on this Mac, its keys in your Keychain and
            the account passwords {name} stored are deleted. This cannot be undone. Mail at your
            providers is not touched.
          </p>
        </Dialog>
      ) : null}
    </Page>
  );
}
