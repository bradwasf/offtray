import type { HostConfig } from '@offtray/contracts';
import { Banner, Button, IconButton, SegmentedControl, Spinner, TextField } from '@offtray/ui';
import { useQueryClient } from '@tanstack/react-query';
import { Ban, Check, Globe, Lock, Plus, ShieldCheck, X } from 'lucide-react';
import { type FormEvent, type ReactNode, useEffect, useState } from 'react';
import { offerReauth } from '../overlays/reauth';
import { call, errorMessage } from '../../api/client';
import { qk } from '../../api/queries';
import { PRODUCT_NAME, SERVER_BINARY } from '../../app/identity';
import {
  checkNewOrigin,
  checkRelyingPartyId,
  isLoopbackHost,
  MAX_ORIGINS,
  suggestRelyingPartyId,
} from '../../lib/origins';
import { confirmAction } from '../overlays/Confirm';
import { useHostConfig, usePasskeys } from './queries';
import { CommandBlock, Note } from './shared';

/* -------------------------------------------------------------- listening */

export function ListeningInfo({ host }: { host: HostConfig }) {
  const { loopbackOnly, port, tls } = host.listen;
  return (
    <dl className="listening">
      <div>
        <dt>Listening</dt>
        <dd>
          {loopbackOnly ? (
            <>
              <code className="inline-code">127.0.0.1:{port}</code> · this computer only
            </>
          ) : (
            <>
              Port <code className="inline-code">{port}</code> on more than this computer
            </>
          )}
        </dd>
      </div>
      <div>
        <dt>Encryption</dt>
        <dd>
          {tls === 'builtin'
            ? 'Built-in HTTPS listener'
            : loopbackOnly
              ? 'Plain HTTP on loopback, which never leaves this computer'
              : 'Plain HTTP: put HTTPS in front before using it from other devices'}
        </dd>
      </div>
      <div>
        <dt>Registered</dt>
        <dd>
          {host.origins.length
            ? host.origins.map((o) => (
                <code key={o} className="inline-code">
                  {o}
                </code>
              ))
            : 'No remote addresses yet'}
        </dd>
      </div>
    </dl>
  );
}

/* ------------------------------------------------------------------ guide */

type Method = 'tailscale' | 'proxy' | 'builtin';

function Steps({ children }: { children: ReactNode }) {
  return <ol className="guide-steps">{children}</ol>;
}

/** Honest, private-network-only ways to reach the server from other devices. */
export function RemoteAccessGuide({ port }: { port: number }) {
  const [method, setMethod] = useState<Method>('tailscale');
  return (
    <div className="guide">
      <SegmentedControl<Method>
        label="Way to reach the server"
        value={method}
        onChange={setMethod}
        options={[
          { value: 'tailscale', label: 'Tailscale Serve' },
          { value: 'proxy', label: 'Your HTTPS proxy' },
          { value: 'builtin', label: 'Built-in HTTPS' },
        ]}
      />
      <div className="guide__panel" aria-live="polite">
        {method === 'tailscale' ? (
          <>
            <p className="guide__lead">
              <span className="recommended">Recommended</span> Tailscale connects your devices over
              a private, encrypted network and gives this computer an HTTPS address with a valid
              certificate. Nothing is opened to the internet.
            </p>
            <Steps>
              <li>
                Install Tailscale on this computer and on each device you’ll use, signed in to the
                same tailnet.
              </li>
              <li>In the Tailscale admin console, turn on MagicDNS and HTTPS certificates.</li>
              <li>
                On this computer, run:
                <CommandBlock
                  label="Tailscale Serve command"
                  command={`tailscale serve --bg http://127.0.0.1:${port}`}
                />
              </li>
              <li>
                Tailscale shows the address it serves, like{' '}
                <code className="inline-code">https://offtray.&lt;your-tailnet&gt;.ts.net</code>{' '}
                (the first part is this computer’s name). Register exactly that address below.
              </li>
            </Steps>
            <Note tone="warning" icon={<Ban />}>
              Use <strong>Serve</strong>, not Funnel: Funnel would publish {PRODUCT_NAME} on the
              public internet.
            </Note>
          </>
        ) : null}
        {method === 'proxy' ? (
          <>
            <p className="guide__lead">
              If you already run a reverse proxy on a network only you can reach (your home network
              behind its router, or a VPN), point it at {PRODUCT_NAME}.
            </p>
            <Steps>
              <li>Serve HTTPS with a certificate your devices trust.</li>
              <li>
                Forward to <code className="inline-code">http://127.0.0.1:{port}</code> on this
                computer, keeping the <code className="inline-code">Host</code> header and paths
                unchanged.
              </li>
              <li>
                Don’t buffer responses: live updates stream from{' '}
                <code className="inline-code">/api/v1/events</code>.
              </li>
              <li>
                Register the exact address, for example{' '}
                <code className="inline-code">https://mail.example.com</code>, below.
              </li>
            </Steps>
            <p className="guide__fine">
              {PRODUCT_NAME} ignores forwarded and proxy identity headers unless a trusted proxy is
              configured, and never treats them as sign-in.
            </p>
          </>
        ) : null}
        {method === 'builtin' ? (
          <>
            <p className="guide__lead">
              <code className="inline-code">{SERVER_BINARY}</code> can serve HTTPS itself with your
              own certificate and key: TLS 1.3, with hybrid post-quantum key exchange for browsers
              that support it.
            </p>
            <Steps>
              <li>
                Get a certificate for a name your devices resolve on your private network, for
                example <code className="inline-code">mail.example.com</code>.
              </li>
              <li>
                Start the server with its listener and certificate options. Listening beyond this
                computer always needs an explicit option;{' '}
                <code className="inline-code">{SERVER_BINARY} run --help</code> lists them.
              </li>
              <li>Register the exact HTTPS address below.</li>
            </Steps>
          </>
        ) : null}
      </div>
      <Note tone="warning" icon={<Lock />}>
        Keep {PRODUCT_NAME} on a private network. Don’t forward a router port to it, publish it to
        the internet or turn off HTTPS. Every request still needs a signed-in device, but a private
        network keeps strangers from even reaching the sign-in page.
      </Note>
      <p className="guide__fine">
        On iPhone or iPad, open the registered HTTPS address in Safari and choose Share → Add to
        Home Screen. Open {PRODUCT_NAME} from the new icon and sign in with a passkey or a pairing
        code.
      </p>
    </div>
  );
}

/* ----------------------------------------------------------------- editor */

/** Edits the exact HTTPS origins and the passkey relying-party ID. */
export function HostConfigEditor({ onSaved }: { onSaved?: (h: HostConfig) => void }) {
  const qc = useQueryClient();
  const host = useHostConfig();
  const passkeys = usePasskeys();
  const [origins, setOrigins] = useState<string[]>([]);
  const [rpId, setRpId] = useState('');
  const [rpTouched, setRpTouched] = useState(false);
  const [draft, setDraft] = useState('');
  const [draftError, setDraftError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [savedAt, setSavedAt] = useState<number | null>(null);

  useEffect(() => {
    if (!host.data) return;
    setOrigins(host.data.origins);
    setRpId(host.data.relyingPartyId ?? '');
  }, [host.data]);

  if (host.isPending) return <Spinner label="Loading the host configuration" />;
  if (host.isError) return <Banner tone="danger">{errorMessage(host.error)}</Banner>;
  const server = host.data;

  const add = (e: FormEvent) => {
    e.preventDefault();
    const c = checkNewOrigin(draft, origins);
    if (!c.ok) {
      setDraftError(c.error);
      return;
    }
    const next = [...origins, c.origin];
    setOrigins(next);
    setDraft('');
    setDraftError(null);
    setSavedAt(null);
    // Suggest a domain until the owner picks one; keep the current one when no single domain fits.
    const suggestion = suggestRelyingPartyId(next);
    if (!rpTouched && !server.relyingPartyId && suggestion) setRpId(suggestion);
  };

  const remove = async (o: string) => {
    if (o === location.origin) {
      const ok = await confirmAction({
        title: 'Remove the address you’re using?',
        body: `This browser reached ${PRODUCT_NAME} at ${o}. After saving, the server will refuse it and this browser will be signed out.`,
        confirmLabel: 'Remove address',
        tone: 'danger',
      });
      if (!ok) return;
    }
    const next = origins.filter((x) => x !== o);
    setOrigins(next);
    setSavedAt(null);
    if (next.length === 0 && !server.relyingPartyId) setRpId('');
  };

  const rpValue = rpId.trim().toLowerCase();
  const rpCheck = rpValue ? checkRelyingPartyId(rpValue, origins) : null;
  const rpChanged = (server.relyingPartyId ?? '') !== rpValue;
  const changed =
    rpChanged ||
    origins.length !== server.origins.length ||
    origins.some((o, i) => server.origins[i] !== o);
  const rpError =
    rpCheck && !rpCheck.ok
      ? rpCheck.error
      : origins.length > 0 && !rpValue
        ? 'Passkeys need a domain: usually the host name of your address.'
        : null;
  const passkeyCount = passkeys.data?.length ?? 0;

  const save = async () => {
    if (rpError && origins.length > 0) return;
    if (rpChanged && server.relyingPartyId && passkeyCount > 0) {
      const ok = await confirmAction({
        title: 'Change the passkey domain?',
        body: `Your ${passkeyCount === 1 ? 'passkey is' : `${passkeyCount} passkeys are`} tied to ${server.relyingPartyId}. After the change ${passkeyCount === 1 ? 'it' : 'they'} will stop working: sign in with a pairing or recovery code and add new passkeys at the new address.`,
        confirmLabel: 'Change domain',
        tone: 'danger',
      });
      if (!ok) return;
    }
    setSaving(true);
    setSaveError(null);
    try {
      const next = await call('updateHostConfig', {
        body: { origins, relyingPartyId: rpValue || null },
      });
      qc.setQueryData(qk.host, next);
      void qc.invalidateQueries({ queryKey: qk.passkeys });
      setSavedAt(Date.now());
      onSaved?.(next);
    } catch (e) {
      setSaveError(`Not saved. ${errorMessage(e)}`);
      offerReauth(e);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="host-editor">
      <div className="host-editor__group">
        <h3 className="host-editor__label" id="origins-label">
          <Globe aria-hidden="true" /> Addresses allowed to reach this server
        </h3>
        <p className="host-editor__hint">
          This computer’s own address always works. Add each HTTPS address you’ll use from other
          devices, exactly as the browser shows it.
        </p>
        {origins.length ? (
          <ul className="origin-list" aria-labelledby="origins-label">
            {origins.map((o) => (
              <li key={o} className="origin">
                <ShieldCheck aria-hidden="true" />
                <code>{o}</code>
                {o === location.origin ? <span className="badge">This browser</span> : null}
                <IconButton size="sm" label={`Remove ${o}`} onClick={() => void remove(o)}>
                  <X />
                </IconButton>
              </li>
            ))}
          </ul>
        ) : null}
        {origins.length < MAX_ORIGINS ? (
          <form className="origin-add" onSubmit={add} method="post" noValidate>
            <TextField
              label="Add an address"
              placeholder="https://offtray.<your-tailnet>.ts.net"
              value={draft}
              error={draftError ?? undefined}
              autoComplete="off"
              spellCheck={false}
              inputMode="url"
              onChange={(e) => {
                setDraft(e.target.value);
                setDraftError(null);
              }}
            />
            <Button type="submit" icon={<Plus />} disabled={!draft.trim()}>
              Add
            </Button>
          </form>
        ) : null}
      </div>

      <div className="host-editor__group">
        <TextField
          label="Passkey domain (relying-party ID)"
          hint={
            <>
              Passkeys are bound to one domain: the host name of your address, or a parent domain
              shared by all of them (example.com covers mail.example.com). Changing it later makes
              existing passkeys stop working.
            </>
          }
          error={origins.length > 0 || rpValue ? (rpError ?? undefined) : undefined}
          value={rpId}
          placeholder={
            origins.length
              ? (suggestRelyingPartyId(origins) ?? 'example.com')
              : 'Set after adding an address'
          }
          disabled={origins.length === 0 && !rpValue}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => {
            setRpId(e.target.value);
            setRpTouched(true);
            setSavedAt(null);
          }}
        />
        {rpChanged && server.relyingPartyId && passkeyCount > 0 ? (
          <Banner tone="warning">
            Changing the domain from <strong>{server.relyingPartyId}</strong> will invalidate{' '}
            {passkeyCount === 1 ? 'your passkey' : `your ${passkeyCount} passkeys`}.
          </Banner>
        ) : null}
      </div>

      {saveError ? (
        <Banner tone="danger" role="alert">
          {saveError}
        </Banner>
      ) : null}
      <div className="row-actions">
        <Button
          variant="primary"
          onClick={() => void save()}
          disabled={!changed || saving || (origins.length > 0 && !!rpError)}
        >
          {saving ? <Spinner size={12} /> : null}
          Save addresses
        </Button>
        {savedAt && !changed ? (
          <span className="saved-flash" role="status">
            <Check aria-hidden="true" /> Saved
          </span>
        ) : null}
      </div>
    </div>
  );
}

/** Compact summary header used above the guide. */
export function HostingIntro() {
  const onLoopback = isLoopbackHost(location.hostname);
  return (
    <p className="step-lead">
      {PRODUCT_NAME} only answers on this computer until you choose a private way in. Your other
      devices then open it at an HTTPS address you register here.
      {onLoopback ? null : (
        <>
          {' '}
          You’re using <code className="inline-code">{location.origin}</code> right now.
        </>
      )}
    </p>
  );
}
