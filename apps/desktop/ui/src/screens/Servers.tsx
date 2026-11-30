import { Banner, Button, Spinner } from '@offtray/ui';
import { Laptop, Pencil, Plus, Server, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { toCmdError } from '../api';
import { Dialog, Page, StatusPill, useBackend } from '../components';
import type { CmdError, ConnectionView, Route, SetupState } from '../types';

function RenameField({ conn, onDone }: { conn: ConnectionView; onDone: () => void }) {
  const backend = useBackend();
  const [value, setValue] = useState(conn.name);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    try {
      await backend.rename(conn.id, value);
      onDone();
    } catch (e) {
      setError(toCmdError(e).message);
    }
  };
  return (
    <form
      className="rename"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <input
        className="ui-input"
        aria-label={`New name for ${conn.name}`}
        value={value}
        maxLength={64}
        autoFocus
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => e.key === 'Escape' && onDone()}
        aria-invalid={error ? true : undefined}
      />
      <Button size="sm" type="submit" variant="primary">
        Save
      </Button>
      <Button size="sm" variant="ghost" onClick={onDone}>
        Cancel
      </Button>
      {error ? <span className="ui-field__error">{error}</span> : null}
    </form>
  );
}

type Removal =
  | { step: 'confirm'; conn: ConnectionView }
  | { step: 'data'; conn: ConnectionView }
  | { step: 'delete'; conn: ConnectionView };

export function Servers({ state, go }: { state: SetupState; go: (r: Route) => void }) {
  const backend = useBackend();
  const [renaming, setRenaming] = useState<string | null>(null);
  const [removal, setRemoval] = useState<Removal | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<CmdError | null>(null);
  const name = state.identity.name;

  const run = async (key: string, fn: () => Promise<void>) => {
    setBusy(key);
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(toCmdError(e));
    } finally {
      setBusy(null);
    }
  };

  const remove = (conn: ConnectionView, deleteData: boolean) =>
    run(`remove-${conn.id}`, async () => {
      setRemoval(null);
      await backend.remove(conn.id, deleteData);
    });

  return (
    <Page title="Servers" lead={`The ${name} servers this Mac knows. Only one is open at a time.`}>
      {state.connections.length === 0 ? (
        <div className="empty">
          <p>No servers yet.</p>
          <Button variant="primary" onClick={() => go('welcome')}>
            Set up {name}
          </Button>
        </div>
      ) : (
        <ul className="servers" aria-label="Saved servers">
          {state.connections.map((c) => (
            <li key={c.id} className={c.active ? 'server is-active' : 'server'}>
              <span className="server__icon" aria-hidden="true">
                {c.kind === 'local' ? <Laptop size={18} /> : <Server size={18} />}
              </span>
              <div className="server__text">
                {renaming === c.id ? (
                  <RenameField conn={c} onDone={() => setRenaming(null)} />
                ) : (
                  <>
                    <span className="server__name">
                      {c.name}
                      {c.active ? <span className="tag tag--accent">Active</span> : null}
                    </span>
                    <span className="server__detail">
                      {c.kind === 'local' ? (
                        <>
                          Runs on this Mac · <StatusPill status={state.host} />
                        </>
                      ) : (
                        c.origin
                      )}
                    </span>
                  </>
                )}
              </div>
              {renaming === c.id ? null : (
                <div className="server__actions">
                  <Button
                    size="sm"
                    variant={c.active ? 'secondary' : 'primary'}
                    onClick={() => void run(`open-${c.id}`, () => backend.open(c.id))}
                    disabled={busy !== null}
                    aria-label={`Open ${c.name}`}
                  >
                    {busy === `open-${c.id}` ? <Spinner size={12} /> : null}
                    {c.active && state.mainWindowOpen ? 'Show' : 'Open'}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => setRenaming(c.id)}
                    aria-label={`Rename ${c.name}`}
                  >
                    <Pencil size={13} aria-hidden="true" />
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => setRemoval({ step: 'confirm', conn: c })}
                    aria-label={`Remove ${c.name}`}
                    disabled={busy !== null}
                  >
                    {busy === `remove-${c.id}` ? (
                      <Spinner size={12} />
                    ) : (
                      <Trash2 size={13} aria-hidden="true" />
                    )}
                  </Button>
                </div>
              )}
            </li>
          ))}
        </ul>
      )}

      {error ? (
        <Banner tone="danger" role="alert">
          {error.message}
        </Banner>
      ) : null}

      <div className="actions">
        <Button icon={<Plus size={14} />} onClick={() => go('remote')}>
          Add a server
        </Button>
        {!state.connections.some((c) => c.kind === 'local') ? (
          <Button variant="ghost" onClick={() => go('local')}>
            Run a server on this Mac
          </Button>
        ) : null}
      </div>

      {removal?.step === 'confirm' && removal.conn.kind === 'remote' ? (
        <Dialog
          title={`Remove “${removal.conn.name}”?`}
          onClose={() => setRemoval(null)}
          actions={
            <>
              <Button variant="ghost" onClick={() => setRemoval(null)} data-autofocus>
                Cancel
              </Button>
              <Button variant="danger" onClick={() => void remove(removal.conn, false)}>
                Remove
              </Button>
            </>
          }
        >
          <p>
            This Mac forgets the address and signs out: its saved sign-in and page data are deleted.
            The server and your mail are not touched; you can add it again any time.
          </p>
        </Dialog>
      ) : null}

      {removal?.step === 'confirm' && removal.conn.kind === 'local' ? (
        <Dialog
          title="Remove the server on this Mac?"
          onClose={() => setRemoval(null)}
          actions={
            <>
              <Button variant="ghost" onClick={() => setRemoval(null)} data-autofocus>
                Cancel
              </Button>
              <Button
                variant="danger"
                onClick={() => setRemoval({ step: 'data', conn: removal.conn })}
              >
                Stop and remove…
              </Button>
            </>
          }
        >
          <p>
            The server on this Mac stops and is removed from this list. Next, you choose what
            happens to its data.
          </p>
        </Dialog>
      ) : null}

      {removal?.step === 'data' ? (
        <Dialog
          title="Keep the encrypted data?"
          onClose={() => setRemoval(null)}
          actions={
            <>
              <Button
                variant="ghost"
                onClick={() => setRemoval({ step: 'delete', conn: removal.conn })}
              >
                Delete data…
              </Button>
              <Button
                variant="primary"
                onClick={() => void remove(removal.conn, false)}
                data-autofocus
              >
                Keep data and remove
              </Button>
            </>
          }
        >
          <p>
            Keeping it is the default: if you set up {name} on this Mac again, your synced mail,
            settings and accounts are still there. The data stays encrypted in the app's folder.
          </p>
        </Dialog>
      ) : null}

      {removal?.step === 'delete' ? (
        <Dialog
          tone="danger"
          title="Delete the local data permanently?"
          onClose={() => setRemoval(null)}
          actions={
            <>
              <Button variant="ghost" onClick={() => setRemoval(null)} data-autofocus>
                Cancel
              </Button>
              <Button variant="danger" onClick={() => void remove(removal.conn, true)}>
                Delete permanently
              </Button>
            </>
          }
        >
          <p>
            This deletes the encrypted mail store on this Mac, its keys in your Keychain and the
            account passwords {name} stored. It cannot be undone. Mail at your providers is not
            touched.
          </p>
        </Dialog>
      ) : null}
    </Page>
  );
}
