import '../setup/setup.css';
import type { ServerMeta, SessionInfo } from '@offtray/contracts';
import { Banner, Button, Spinner, TextField } from '@offtray/ui';
import {
  ArrowLeft,
  Fingerprint,
  KeyRound,
  LifeBuoy,
  MonitorSmartphone,
  PenLine,
} from 'lucide-react';
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from 'react';
import { call } from '../../api/client';
import { ScreenFrame } from '../../app/BootScreens';
import { PRODUCT_NAME } from '../../app/identity';
import { codeLooksComplete, defaultDeviceName, normalizeCode } from '../../lib/codes';
import { isMacShell } from '../../lib/shell';
import { useStore } from '../../lib/store';
import { getPasskeyAssertion, passkeySupport, webauthnErrorMessage } from '../../lib/webauthn';
import { preservedDraftStore } from '../../state/unsent';
import { type AuthFailure, CodeField, describeAuthError, LockoutNotice } from '../setup/shared';

type Method = 'choose' | 'pairing' | 'recovery';

interface Props {
  meta: ServerMeta;
  sessionEnded: boolean;
  onSignedIn: (session: SessionInfo) => void;
}

/** Sign in on a server that already has an owner: passkey, pairing code or recovery code. */
export default function SignIn({ meta, sessionEnded, onSignedIn }: Props) {
  const support = passkeySupport();
  const passkeys = meta.auth.passkeys && support.available;
  const [method, setMethod] = useState<Method>('choose');
  const [deviceName, setDeviceName] = useState(() =>
    isMacShell() ? defaultDeviceName({ userAgent: '', shell: true }) : defaultDeviceName(),
  );
  const [failure, setFailure] = useState<AuthFailure | null>(null);
  const [busy, setBusy] = useState(false);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const locked =
    failure?.lockedUntil !== undefined &&
    failure.lockedUntil !== null &&
    failure.lockedUntil > Date.now();

  useEffect(() => {
    headingRef.current?.focus();
  }, [method]);

  const go = (m: Method) => {
    setFailure((f) => (f?.lockedUntil ? f : null));
    setMethod(m);
  };

  const name = deviceName.trim() || defaultDeviceName();

  const withPasskey = async () => {
    setBusy(true);
    setFailure(null);
    try {
      const challenge = await call('passkeyLoginOptions');
      let credential: Record<string, unknown>;
      try {
        credential = await getPasskeyAssertion(challenge.options);
      } catch (e) {
        setFailure({ message: webauthnErrorMessage(e, 'get'), lockedUntil: null });
        return;
      }
      const session = await call('passkeyLoginVerify', {
        body: { challengeId: challenge.challengeId, deviceName: name, credential },
      });
      onSignedIn(session);
    } catch (e) {
      setFailure(describeAuthError(e, 'passkey'));
    } finally {
      setBusy(false);
    }
  };

  return (
    <ScreenFrame className="signin" label="Sign in">
      <div className="auth-card">
        {sessionEnded ? <SessionEndedNotice /> : null}
        {method === 'choose' ? (
          <>
            <h1 className="auth-card__title" tabIndex={-1} ref={headingRef}>
              Sign in
            </h1>
            <p className="auth-card__lead">
              to your {PRODUCT_NAME} server at <code className="inline-code">{location.host}</code>
            </p>
            {failure?.lockedUntil ? (
              <LockoutNotice until={failure.lockedUntil} onDone={() => setFailure(null)} />
            ) : failure ? (
              <Banner tone="danger" role="alert">
                {failure.message}
              </Banner>
            ) : null}
            <div className="auth-methods">
              {passkeys ? (
                <Button
                  variant="primary"
                  className="auth-methods__primary"
                  icon={busy ? undefined : <Fingerprint />}
                  onClick={() => void withPasskey()}
                  disabled={busy || locked}
                >
                  {busy ? <Spinner size={12} /> : null}
                  {busy ? 'Waiting for your passkey…' : 'Use a passkey'}
                </Button>
              ) : null}
              {passkeys ? (
                <div className="auth-methods__or" aria-hidden="true">
                  <span>or</span>
                </div>
              ) : null}
              <MethodButton
                icon={<MonitorSmartphone />}
                title="Enter a pairing code"
                body="Create one on a device that’s already signed in: Settings › Devices & security › Add a device."
                onClick={() => go('pairing')}
              />
              {meta.auth.recoveryCode ? (
                <MethodButton
                  icon={<LifeBuoy />}
                  title="Use a recovery code"
                  body="One of the codes you saved when you set up this server."
                  onClick={() => go('recovery')}
                />
              ) : null}
            </div>
            {!passkeys ? <PasskeyHint meta={meta} reason={support.reason} /> : null}
          </>
        ) : (
          <CodeForm
            kind={method}
            headingRef={headingRef}
            deviceName={name}
            failure={failure}
            setFailure={setFailure}
            onBack={() => go('choose')}
            onSignedIn={onSignedIn}
          />
        )}
        <DeviceNameField value={deviceName} onChange={setDeviceName} />
      </div>
    </ScreenFrame>
  );
}

function MethodButton({
  icon,
  title,
  body,
  onClick,
}: {
  icon: ReactNode;
  title: string;
  body: string;
  onClick: () => void;
}) {
  return (
    <button type="button" className="method" onClick={onClick}>
      <span className="method__icon" aria-hidden="true">
        {icon}
      </span>
      <span className="method__text">
        <span className="method__title">{title}</span>
        <span className="method__body">{body}</span>
      </span>
    </button>
  );
}

function PasskeyHint({ meta, reason }: { meta: ServerMeta; reason: string | null }) {
  let text: string | null = null;
  if (reason === 'ip-address' || reason === 'insecure' || !meta.auth.passkeysAvailable)
    text = 'Passkeys work when you open this server at its registered HTTPS address.';
  else if (reason === 'unsupported') text = 'This browser doesn’t offer passkeys.';
  else if (!meta.auth.passkeys) text = 'No passkey is set up for this address yet.';
  return text ? <p className="auth-card__fine">{text}</p> : null;
}

function SessionEndedNotice() {
  const draft = useStore(preservedDraftStore, (d) => d);
  // Typed text exists only in this window's memory: warn before it could be lost.
  useEffect(() => {
    if (!draft) return;
    const onUnload = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', onUnload);
    return () => window.removeEventListener('beforeunload', onUnload);
  }, [draft]);
  return (
    <Banner tone={draft ? 'warning' : 'info'} className="session-ended" role="status">
      <strong>This device was signed out.</strong> The session ended or was revoked from another
      device. Your mail is safe on the server.
      {draft ? (
        <>
          {' '}
          <span className="session-ended__draft">
            <PenLine aria-hidden="true" className="inline-icon" /> The message you were writing
            {draft.unsaved ? ', including changes not yet saved,' : ''} is kept in this window. Sign
            in here without reloading and it will reopen.
          </span>
        </>
      ) : null}
    </Banner>
  );
}

function DeviceNameField({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  const [editing, setEditing] = useState(false);
  if (!editing)
    return (
      <p className="device-name">
        This device will appear as <strong>{value.trim() || defaultDeviceName()}</strong>.{' '}
        <button type="button" className="text-link" onClick={() => setEditing(true)}>
          Rename
        </button>
      </p>
    );
  return (
    <div className="device-name device-name--editing">
      <TextField
        label="Device name"
        hint="Shown in your list of signed-in devices."
        value={value}
        maxLength={64}
        autoFocus
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter') setEditing(false);
        }}
      />
      <Button size="sm" variant="ghost" onClick={() => setEditing(false)}>
        Done
      </Button>
    </div>
  );
}

function CodeForm({
  kind,
  headingRef,
  deviceName,
  failure,
  setFailure,
  onBack,
  onSignedIn,
}: {
  kind: 'pairing' | 'recovery';
  headingRef: React.RefObject<HTMLHeadingElement | null>;
  deviceName: string;
  failure: AuthFailure | null;
  setFailure: (f: AuthFailure | null) => void;
  onBack: () => void;
  onSignedIn: (s: SessionInfo) => void;
}) {
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const locked =
    failure?.lockedUntil !== undefined &&
    failure.lockedUntil !== null &&
    failure.lockedUntil > Date.now();

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!codeLooksComplete(code) || busy || locked) return;
    setBusy(true);
    setFailure(null);
    try {
      const body = { code: normalizeCode(code), deviceName };
      const session =
        kind === 'pairing'
          ? await call('enroll', { body })
          : await call('recoverySignIn', { body });
      setCode('');
      onSignedIn(session);
    } catch (err) {
      const f = describeAuthError(err, kind);
      setFailure(f);
      // A lockout makes the typed code useless; a typo is easier to fix in place.
      if (f.lockedUntil) setCode('');
      else requestAnimationFrame(() => inputRef.current?.select());
    } finally {
      setBusy(false);
    }
  };

  const pairing = kind === 'pairing';
  return (
    <form className="code-form" onSubmit={(e) => void submit(e)} method="post" noValidate>
      <button type="button" className="back-link" onClick={onBack}>
        <ArrowLeft aria-hidden="true" /> Other ways to sign in
      </button>
      <h1 className="auth-card__title" tabIndex={-1} ref={headingRef}>
        {pairing ? 'Enter a pairing code' : 'Use a recovery code'}
      </h1>
      <p className="auth-card__lead">
        {pairing ? (
          <>
            On a device that’s already signed in, open Settings › Devices &amp; security and choose{' '}
            <strong>Add a device</strong>. Type the code it shows.
          </>
        ) : (
          <>Type one of the recovery codes you saved when you set up {PRODUCT_NAME}.</>
        )}
      </p>
      {!pairing ? (
        <Banner tone="warning" icon={<KeyRound />}>
          Each recovery code works <strong>only once</strong>. After signing in, add a passkey or
          create new codes so you don’t run out.
        </Banner>
      ) : null}
      {failure?.lockedUntil ? (
        <LockoutNotice until={failure.lockedUntil} onDone={() => setFailure(null)} />
      ) : null}
      <CodeField
        ref={inputRef}
        label={pairing ? 'Pairing code' : 'Recovery code'}
        placeholder={pairing ? 'XXXX-XXXX-XXXX' : 'XXXXX-XXXXX'}
        value={code}
        onChange={setCode}
        oneTime={pairing}
        autoFocus
        disabled={locked}
        error={failure && !failure.lockedUntil ? failure.message : undefined}
      />
      <Button
        type="submit"
        variant="primary"
        className="code-form__submit"
        disabled={!codeLooksComplete(code) || busy || locked}
      >
        {busy ? <Spinner size={12} /> : null}
        Sign in
      </Button>
    </form>
  );
}
