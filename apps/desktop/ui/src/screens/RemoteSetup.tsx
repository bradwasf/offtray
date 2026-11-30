import { Banner, Button, Spinner, TextField } from '@offtray/ui';
import { CircleCheck, Lock, ShieldAlert } from 'lucide-react';
import { useId, useRef, useState, type FormEvent } from 'react';
import { toCmdError } from '../api';
import { Page, useBackend } from '../components';
import type { CheckResult, CmdError, SetupState } from '../types';

const ERROR_TITLES: Record<string, string> = {
  address: 'Check the address',
  unreachable: 'Server not reachable',
  timeout: 'No answer from the server',
  certificate: 'Certificate problem',
  tls: 'Secure connection failed',
  redirected: 'The server redirected',
  http_status: 'Unexpected answer',
  not_offtray: 'Not an Offtray server',
  incompatible_version: 'Incompatible version',
  invalid_response: 'Unexpected answer',
};

export function errorTitle(kind: string): string {
  return ERROR_TITLES[kind] ?? 'Could not check the server';
}

function SignInMethods({ result, name }: { result: CheckResult; name: string }) {
  const { meta } = result;
  const methods = [
    meta.auth.passkeys ? 'Passkey' : null,
    meta.auth.enrollmentCode
      ? meta.setup === 'needs_owner'
        ? 'Setup code'
        : 'Pairing code'
      : null,
    meta.auth.recoveryCode ? 'Recovery code' : null,
  ].filter((m): m is string => m !== null);
  return (
    <div className="found" role="status">
      <div className="found__head">
        <CircleCheck size={18} aria-hidden="true" className="found__icon" />
        <div>
          <p className="found__title">{name} server found</p>
          <p className="found__origin">
            {result.secure ? <Lock size={12} aria-label="HTTPS" /> : null}
            {result.origin}
          </p>
        </div>
      </div>
      <dl className="found__facts">
        <div>
          <dt>Version</dt>
          <dd>
            {meta.serverVersion} · API {meta.apiVersion}
          </dd>
        </div>
        <div>
          <dt>Runs as</dt>
          <dd>{meta.mode === 'headless' ? 'Standalone server' : 'Desktop host on a Mac'}</dd>
        </div>
        <div>
          <dt>Setup</dt>
          <dd>
            {meta.setup === 'ready'
              ? 'Ready. Sign in on the next screen.'
              : 'Not set up yet. Have the one-time setup code from the server’s console ready.'}
          </dd>
        </div>
        <div>
          <dt>Sign in with</dt>
          <dd className="chips">
            {methods.map((m) => (
              <span key={m} className="chip">
                {m}
              </span>
            ))}
          </dd>
        </div>
      </dl>
    </div>
  );
}

export function RemoteSetup({ state, onDone }: { state: SetupState; onDone: () => void }) {
  const backend = useBackend();
  const name = state.identity.name;
  const [address, setAddress] = useState('');
  const [checking, setChecking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<CmdError | null>(null);
  const [result, setResult] = useState<CheckResult | null>(null);
  const [label, setLabel] = useState('');
  const errorId = useId();
  const inputRef = useRef<HTMLInputElement>(null);

  const check = async (e?: FormEvent) => {
    e?.preventDefault();
    setChecking(true);
    setError(null);
    setResult(null);
    try {
      const r = await backend.checkServer(address);
      setResult(r);
      setLabel(r.suggestedName);
    } catch (err) {
      setError(toCmdError(err));
      inputRef.current?.focus();
    } finally {
      setChecking(false);
    }
  };

  const save = async () => {
    if (!result) return;
    setSaving(true);
    setError(null);
    try {
      await backend.addRemote(result.origin, label.trim() || result.suggestedName);
      onDone();
    } catch (err) {
      setError(toCmdError(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Page
      title="Connect to your server"
      lead={`Enter the HTTPS address of your ${name} server. Sign-in happens on the server's own page next.`}
    >
      <form className="address-form" onSubmit={(e) => void check(e)} noValidate>
        <TextField
          ref={inputRef}
          label="Server address"
          placeholder="https://mail.example.com"
          value={address}
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
          inputMode="url"
          autoComplete="url"
          onChange={(e) => {
            setAddress(e.target.value);
            if (result) setResult(null);
          }}
          hint="For example the address Tailscale Serve gives your server (it ends in …ts.net)."
          aria-describedby={error ? errorId : undefined}
        />
        <Button
          type="submit"
          variant={result ? 'secondary' : 'primary'}
          disabled={checking || !address.trim()}
          aria-busy={checking}
        >
          {checking ? <Spinner size={13} /> : null}
          {checking ? 'Checking…' : 'Check server'}
        </Button>
      </form>

      {error ? (
        <Banner tone="danger" role="alert" id={errorId} icon={<ShieldAlert size={16} />}>
          <strong>{errorTitle(error.kind)}.</strong> {error.message}
        </Banner>
      ) : null}

      {result ? (
        <>
          <SignInMethods result={result} name={name} />
          <TextField
            label="Name on this Mac"
            value={label}
            maxLength={64}
            onChange={(e) => setLabel(e.target.value)}
            hint="Only shown in this app's Servers list and menu bar."
          />
          <div className="actions">
            <Button
              variant="primary"
              onClick={() => void save()}
              disabled={saving}
              aria-busy={saving}
            >
              {saving ? <Spinner size={13} /> : null}
              Save and open
            </Button>
          </div>
        </>
      ) : null}

      <p className="footnote">
        Only <code>https://</code> addresses are accepted (plain <code>http://</code> only for this
        Mac). Certificate errors cannot be bypassed.
      </p>
    </Page>
  );
}
