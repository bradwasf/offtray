import './setup.css';
import '../settings/settings.css';
import type { ServerMeta, SessionInfo } from '@offtray/contracts';
import { Banner, Button, Kbd, Spinner, TextField } from '@offtray/ui';
import { useQueryClient } from '@tanstack/react-query';
import { Check, CircleCheck, Fingerprint, Lock, SquareTerminal } from 'lucide-react';
import { type FormEvent, type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import { call } from '../../api/client';
import { qk, useAccounts } from '../../api/queries';
import { ScreenFrame } from '../../app/BootScreens';
import { PRODUCT_NAME, SERVER_BINARY } from '../../app/identity';
import { codeLooksComplete, defaultDeviceName, normalizeCode } from '../../lib/codes';
import { cx } from '../../lib/cx';
import { isApplePlatform } from '../../lib/keyboard';
import { isMacShell } from '../../lib/shell';
import { formatFull } from '../../lib/time';
import { ConfirmHost, confirmAction } from '../overlays/Confirm';
import { Toasts } from '../overlays/Toasts';
import { AddAccount } from '../settings/AddAccount';
import { HostConfigEditor, HostingIntro, ListeningInfo, RemoteAccessGuide } from './Hosting';
import { PasskeyCreate, PasskeyUnavailable } from './Passkeys';
import { useHostConfig, usePasskeySupport, usePasskeys, useRecoveryStatus } from './queries';
import { RecoveryCodesReveal } from './Recovery';
import { type AuthFailure, CodeField, describeAuthError, LockoutNotice, Note } from './shared';

export type StepId = 'claim' | 'secure' | 'remote' | 'mail' | 'done';

const STEP_TITLE: Record<StepId, string> = {
  claim: 'Claim this server',
  secure: 'Secure your access',
  remote: 'Reach it from your other devices',
  mail: 'Add your mail',
  done: 'You’re all set',
};

/** Short labels for the step list. */
const STEP_LABEL: Record<StepId, string> = {
  claim: 'Claim this server',
  secure: 'Secure your access',
  remote: 'Other devices',
  mail: 'Add your mail',
  done: 'Done',
};

interface Props {
  meta: ServerMeta;
  /** Null until the server has been claimed on this device. */
  session: SessionInfo | null;
  onSignedIn?: (session: SessionInfo) => void;
  onFinish?: () => void;
}

/**
 * First-run setup for a self-hosted server. Progress comes from the server
 * (claimed, recovery codes, registered addresses, accounts), so leaving and
 * coming back resumes where the owner stopped, on any device.
 */
export default function Setup({ meta, session, onSignedIn, onFinish }: Props) {
  const hostMode = (session?.mode ?? meta.mode) === 'desktop-host';
  const signedIn = session !== null;
  const steps: StepId[] = hostMode
    ? ['secure', 'remote', 'mail', 'done']
    : ['claim', 'secure', 'remote', 'mail', 'done'];

  const recovery = useRecoveryStatus(signedIn);
  const passkeys = usePasskeys(signedIn);
  const host = useHostConfig(signedIn);
  const accounts = useAccounts(signedIn);
  const loading =
    signedIn && (recovery.isPending || passkeys.isPending || host.isPending || accounts.isPending);

  const secured = (recovery.data?.generatedAt ?? null) !== null;
  const reachable = (host.data?.origins.length ?? 0) > 0;
  const hasMail = (accounts.data?.length ?? 0) > 0;

  const [step, setStep] = useState<StepId | null>(signedIn ? null : 'claim');
  // Choose where to resume once the server's state is known.
  useEffect(() => {
    if (step !== null || loading) return;
    setStep(!secured && !hostMode ? 'secure' : hasMail ? 'done' : !secured ? 'secure' : 'mail');
  }, [step, loading, secured, hostMode, hasMail]);

  const headingRef = useRef<HTMLHeadingElement>(null);
  const firstRender = useRef(true);
  useEffect(() => {
    if (firstRender.current) {
      firstRender.current = false;
      return;
    }
    headingRef.current?.focus();
  }, [step]);

  const done = (s: StepId): boolean =>
    s === 'claim'
      ? signedIn
      : s === 'secure'
        ? secured
        : s === 'remote'
          ? reachable
          : s === 'mail'
            ? hasMail
            : false;
  const reachableStep = (s: StepId): boolean => {
    if (!signedIn) return s === 'claim';
    if (s === 'claim') return false;
    if (s === 'done') return hasMail;
    // Without a desktop app to fall back on, recovery codes come before anything else.
    return hostMode || secured || s === 'secure';
  };
  const next = (from: StepId) => {
    const i = steps.indexOf(from);
    setStep(steps[i + 1] ?? 'done');
  };

  if (step === null)
    return (
      <ScreenFrame>
        <Spinner label="Loading setup" />
      </ScreenFrame>
    );

  const index = steps.indexOf(step);
  return (
    <ScreenFrame wide className="setup" label={`Set up ${PRODUCT_NAME}`}>
      <div className="setup__layout">
        <nav className="setup__rail" aria-label="Setup steps">
          <p className="setup__eyebrow">
            Set up <span className="ui-visually-hidden">{PRODUCT_NAME}</span>
          </p>
          <p className="setup__progress" aria-hidden="true">
            Step {index + 1} of {steps.length}
          </p>
          <ol className="steps">
            {steps.map((s, i) => {
              const isDone = done(s) && s !== step;
              const optional = s === 'remote' || (hostMode && s === 'secure');
              const can = reachableStep(s) && s !== step;
              return (
                <li key={s}>
                  <button
                    type="button"
                    className={cx('step', s === step && 'is-current', isDone && 'is-done')}
                    aria-current={s === step ? 'step' : undefined}
                    disabled={!can}
                    onClick={() => setStep(s)}
                  >
                    <span className="step__marker" aria-hidden="true">
                      {isDone ? <Check /> : i + 1}
                    </span>
                    <span className="step__text">
                      <span className="step__title">{STEP_LABEL[s]}</span>
                      {optional ? <span className="step__tag">Optional</span> : null}
                    </span>
                    <span className="ui-visually-hidden">
                      {isDone ? ' (done)' : s === step ? ' (current step)' : ''}
                    </span>
                  </button>
                </li>
              );
            })}
          </ol>
          <div className="setup__progressbar" aria-hidden="true">
            <span style={{ width: `${((index + 1) / steps.length) * 100}%` }} />
          </div>
        </nav>
        <section className="setup__content" aria-labelledby="setup-step-title">
          <h1 id="setup-step-title" className="step-title" tabIndex={-1} ref={headingRef}>
            {STEP_TITLE[step]}
          </h1>
          {step === 'claim' ? (
            <ClaimStep onClaimed={(s) => onSignedIn?.(s)} />
          ) : step === 'secure' ? (
            <SecureStep hostMode={hostMode} onContinue={() => next('secure')} />
          ) : step === 'remote' ? (
            <RemoteStep onContinue={() => next('remote')} />
          ) : step === 'mail' ? (
            <MailStep onAdded={() => setStep('done')} />
          ) : (
            <DoneStep onFinish={() => onFinish?.()} />
          )}
        </section>
      </div>
      <Toasts />
      <ConfirmHost />
    </ScreenFrame>
  );
}

/* -------------------------------------------------------------------- claim */

function ClaimStep({ onClaimed }: { onClaimed: (s: SessionInfo) => void }) {
  const [code, setCode] = useState('');
  const [deviceName, setDeviceName] = useState(() => defaultDeviceName());
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<AuthFailure | null>(null);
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
      const session = await call('enroll', {
        body: { code: normalizeCode(code), deviceName: deviceName.trim() || defaultDeviceName() },
      });
      setCode('');
      onClaimed(session);
    } catch (err) {
      const f = describeAuthError(err, 'setup');
      setFailure(f);
      if (f.lockedUntil) setCode('');
      else requestAnimationFrame(() => inputRef.current?.select());
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="step-body">
      <p className="step-lead">
        A new {PRODUCT_NAME} server belongs to nobody until someone enters its one-time setup code.
        That way, the first person to reach a new server over the network can’t take it over.
      </p>
      <div className="where">
        <span className="where__icon" aria-hidden="true">
          <SquareTerminal />
        </span>
        <p>
          <strong>Where to find it:</strong> printed in the terminal where{' '}
          <code className="inline-code">{SERVER_BINARY}</code> is running. When it runs as a service
          (no terminal), it’s in <code className="inline-code">setup-code.txt</code> in the server’s
          data directory, readable only by the server’s user; running{' '}
          <code className="inline-code">{SERVER_BINARY} setup-code</code> in a terminal prints a
          fresh one. It’s never sent over the network.
        </p>
      </div>
      {failure?.alreadyClaimed ? (
        <Banner
          tone="info"
          role="alert"
          actions={
            <Button size="sm" onClick={() => location.reload()}>
              Go to sign in
            </Button>
          }
        >
          {failure.message}
        </Banner>
      ) : null}
      {failure?.lockedUntil ? (
        <LockoutNotice until={failure.lockedUntil} onDone={() => setFailure(null)} />
      ) : null}
      <form className="claim-form" onSubmit={(e) => void submit(e)} method="post" noValidate>
        <CodeField
          ref={inputRef}
          label="Setup code"
          value={code}
          onChange={setCode}
          autoFocus
          disabled={locked}
          error={
            failure && !failure.lockedUntil && !failure.alreadyClaimed ? failure.message : undefined
          }
        />
        <TextField
          label="Name for this device"
          hint="Shown in your list of signed-in devices."
          value={deviceName}
          maxLength={64}
          onChange={(e) => setDeviceName(e.target.value)}
        />
        <div className="row-actions">
          <Button
            type="submit"
            variant="primary"
            disabled={!codeLooksComplete(code) || busy || locked}
          >
            {busy ? <Spinner size={12} /> : null}
            Claim server
          </Button>
        </div>
      </form>
    </div>
  );
}

/* ------------------------------------------------------------------- secure */

function SecureStep({ hostMode, onContinue }: { hostMode: boolean; onContinue: () => void }) {
  const qc = useQueryClient();
  const passkeys = usePasskeys();
  const recovery = useRecoveryStatus();
  const support = usePasskeySupport();
  const [skippedPasskey, setSkippedPasskey] = useState(false);
  const [regenerating, setRegenerating] = useState(false);
  const list = passkeys.data ?? [];
  const generatedAt = recovery.data?.generatedAt ?? null;
  const passkeyPhaseDone =
    list.length > 0 || skippedPasskey || (!support.available && !support.pending);

  return (
    <div className="step-body">
      <p className="step-lead">
        {hostMode
          ? `The ${PRODUCT_NAME} app on this Mac signs itself in. To use ${PRODUCT_NAME} from a browser or another device later, set up a passkey and recovery codes now, or skip this for now.`
          : support.available
            ? 'Next time, sign in with a passkey: your device unlocks it with a fingerprint, face or PIN, and it can’t be phished. Recovery codes get you back in if you ever lose your devices.'
            : 'Save a set of recovery codes: they get you back in if you ever lose your signed-in devices. A passkey can follow once you reach this server at an HTTPS address.'}
      </p>

      <section className="secure-part" aria-labelledby="secure-passkey">
        <h2 id="secure-passkey" className="secure-part__title">
          <span className={cx('part-marker', list.length > 0 && 'is-done')} aria-hidden="true">
            {list.length > 0 ? <Check /> : <Fingerprint />}
          </span>
          Passkey
        </h2>
        {list.length > 0 ? (
          <p className="secure-part__done">
            <CircleCheck aria-hidden="true" className="inline-icon" />{' '}
            {list.length === 1
              ? `“${list[0]?.name ?? 'Passkey'}” is ready.`
              : `${list.length} passkeys are ready.`}
          </p>
        ) : !support.available && support.reason ? (
          <PasskeyUnavailable reason={support.reason} />
        ) : skippedPasskey ? (
          <p className="secure-part__muted">
            Skipped. Add one any time in Settings › Devices &amp; security.
          </p>
        ) : (
          <>
            <PasskeyCreate onCreated={() => void qc.invalidateQueries({ queryKey: qk.passkeys })} />
            <button type="button" className="text-link" onClick={() => setSkippedPasskey(true)}>
              Skip the passkey for now
            </button>
          </>
        )}
      </section>

      <section
        className={cx('secure-part', !passkeyPhaseDone && 'is-waiting')}
        aria-labelledby="secure-recovery"
      >
        <h2 id="secure-recovery" className="secure-part__title">
          <span className={cx('part-marker', generatedAt && 'is-done')} aria-hidden="true">
            {generatedAt ? <Check /> : <Lock />}
          </span>
          Recovery codes
        </h2>
        {generatedAt && !regenerating ? (
          <>
            <p className="secure-part__done">
              <CircleCheck aria-hidden="true" className="inline-icon" /> Created{' '}
              {formatFull(generatedAt, Intl.DateTimeFormat().resolvedOptions().timeZone)}. They
              aren’t shown again.
            </p>
            <button
              type="button"
              className="text-link"
              onClick={() =>
                void confirmAction({
                  title: 'Create a new set of recovery codes?',
                  body: 'The codes you have now will stop working immediately.',
                  confirmLabel: 'Create new codes',
                  tone: 'danger',
                }).then((ok) => ok && setRegenerating(true))
              }
            >
              Didn’t save them? Create a new set
            </button>
          </>
        ) : passkeyPhaseDone || regenerating ? (
          <>
            <p className="secure-part__muted">
              Ten single-use codes. Keep them somewhere safe and separate from this device.
            </p>
            <RecoveryCodesReveal
              autoStart={regenerating}
              startLabel="Show my recovery codes"
              doneLabel={regenerating ? 'Done' : 'Continue'}
              onDone={() => {
                void qc.invalidateQueries({ queryKey: qk.recovery });
                if (regenerating) setRegenerating(false);
                else onContinue();
              }}
            />
          </>
        ) : (
          <p className="secure-part__muted">After the passkey.</p>
        )}
      </section>

      {generatedAt || hostMode ? (
        <div className="step-footer">
          {generatedAt ? (
            <Button variant="primary" onClick={onContinue}>
              Continue
            </Button>
          ) : (
            <Button variant="ghost" onClick={onContinue}>
              Skip for now
            </Button>
          )}
        </div>
      ) : null}
    </div>
  );
}

/* ------------------------------------------------------------------- remote */

function RemoteStep({ onContinue }: { onContinue: () => void }) {
  const host = useHostConfig();
  const configured = (host.data?.origins.length ?? 0) > 0;
  return (
    <div className="step-body">
      <HostingIntro />
      {host.data ? <ListeningInfo host={host.data} /> : <Spinner label="Loading" />}
      <h2 className="step-subtitle">Choose a private way in</h2>
      <RemoteAccessGuide port={host.data?.listen.port ?? 0} />
      <h2 className="step-subtitle">Register the address</h2>
      <HostConfigEditor />
      <div className="step-footer">
        <Button variant={configured ? 'primary' : 'secondary'} onClick={onContinue}>
          {configured ? 'Continue' : 'Skip for now'}
        </Button>
        {!configured ? (
          <span className="step-footer__hint">You can do this later in Settings › Hosting.</span>
        ) : null}
      </div>
    </div>
  );
}

/* --------------------------------------------------------------------- mail */

function MailStep({ onAdded }: { onAdded: () => void }) {
  const accounts = useAccounts();
  const existing = accounts.data ?? [];
  const [adding, setAdding] = useState(false);
  if (existing.length > 0 && !adding) {
    // Accounts already exist (for example the demo accounts of `--demo`).
    return (
      <div className="step-body">
        <p className="step-lead">
          {existing.length === 1
            ? 'This server already has a mail account.'
            : `This server already has ${existing.length} mail accounts.`}{' '}
          You can add more now or later in Settings › Accounts.
        </p>
        <ul className="setup-accounts" aria-label="Mail accounts">
          {existing.map((a) => (
            <li key={a.id}>
              <CircleCheck aria-hidden="true" className="inline-icon" />{' '}
              <strong>{a.displayName}</strong> <span>{a.emailAddress}</span>
            </li>
          ))}
        </ul>
        <div className="step-footer">
          <Button variant="primary" onClick={onAdded}>
            Continue
          </Button>
          <Button variant="ghost" onClick={() => setAdding(true)}>
            Add another account
          </Button>
        </div>
      </div>
    );
  }
  return (
    <div className="step-body">
      <p className="step-lead">
        Connect a mailbox. Mail stays with your provider; {PRODUCT_NAME} keeps an encrypted copy on
        this server and connects to nobody else. Or look around first with synthetic demo mail.
      </p>
      <AddAccount variant="setup" onDone={onAdded} />
    </div>
  );
}

/* --------------------------------------------------------------------- done */

function DoneStep({ onFinish }: { onFinish: () => void }) {
  const mod = isApplePlatform() ? '⌘' : 'Ctrl';
  const tips: { keys: string[]; text: ReactNode }[] = useMemo(
    () => [
      { keys: ['C'], text: 'Write a new message' },
      { keys: ['/'], text: 'Search your mail' },
      { keys: ['E'], text: 'Mark a conversation done (archive)' },
      { keys: [mod, 'K'], text: 'Run any command' },
      { keys: ['?'], text: 'See every shortcut' },
    ],
    [mod],
  );
  return (
    <div className="step-body done-step">
      <p className="step-lead">
        {PRODUCT_NAME} is ready. A few things worth knowing before you start:
      </p>
      <ul className="tips" aria-label="Keyboard shortcuts">
        {tips.map((t) => (
          <li key={t.keys.join('+')}>
            <span className="tips__keys">
              {t.keys.map((k) => (
                <Kbd key={k}>{k}</Kbd>
              ))}
            </span>
            <span>{t.text}</span>
          </li>
        ))}
      </ul>
      <Note>
        <strong>Settings</strong> live behind the gear at the bottom of the sidebar
        {isMacShell() ? ' or in the app menu' : ''} ({mod} ,). Add another device under{' '}
        <em>Devices &amp; security</em>, and remote access under <em>Hosting</em>.
      </Note>
      <div className="step-footer">
        <Button variant="primary" onClick={onFinish} autoFocus>
          Open inbox
        </Button>
      </div>
    </div>
  );
}
