import type {
  Account,
  AccountTestResult,
  ImapSmtpSettings,
  OAuthAuthorization,
  ProviderPreset,
  TlsInfo,
  TransportSecurity,
} from '@offtray/contracts';
import { Banner, Button, Spinner, TextField } from '@offtray/ui';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  ArrowLeft,
  Check,
  ExternalLink,
  FlaskConical,
  Server,
  ShieldCheck,
  TriangleExclamationPoint,
  X,
} from 'lucide-react';
import { type FormEvent, useEffect, useRef, useState } from 'react';
import { call, errorMessage, isApiError } from '../../api/client';
import { qk } from '../../api/queries';
import { PRODUCT_NAME } from '../../app/identity';
import { cx } from '../../lib/cx';
import { isLoopbackHost } from '../../lib/origins';
import { openExternal, safeExternalUrl } from '../../lib/shell';
import { offerReauth } from '../overlays/reauth';
import { CopyButton } from '../setup/shared';
import { OAuthReauthLead, OAuthReauthResult, reauthorize } from './reauthorizeShared';
import { MicrosoftOAuth } from './MicrosoftOAuth';
import { STEP_FAILURE, buildAuth, deriveUsernames, firstFailure, guidanceFor } from './usernames';

const STATUS_TEXT: Record<ProviderPreset['status'], string> = {
  'live-tested': 'Tested with the live service',
  'fixture-tested': 'Tested against simulated servers, not yet against the real provider',
  implemented: 'Implemented, not yet tested with this service',
  planned: 'Planned, not available yet',
  unsupported: 'Not supported',
};

const STEP_TEXT: Record<AccountTestResult['steps'][number]['name'], string> = {
  resolve: 'Find the server',
  imap_connect: 'Connect to incoming mail (IMAP)',
  imap_auth: 'Sign in to incoming mail',
  imap_capabilities: 'Check server features',
  smtp_connect: 'Connect to outgoing mail (SMTP)',
  smtp_auth: 'Sign in to outgoing mail',
};

export function TlsLine({ tls }: { tls: TlsInfo }) {
  return (
    <span className={cx('tls-line', tls.postQuantum && 'is-pq')}>
      <ShieldCheck aria-hidden="true" />
      <span>
        {tls.protocol} ·{' '}
        {tls.postQuantum ? (
          <strong>Hybrid post-quantum key exchange</strong>
        ) : (
          'Classical key exchange'
        )}
        {tls.keyExchangeGroup ? (
          <span className="tls-line__group"> ({tls.keyExchangeGroup})</span>
        ) : null}
      </span>
    </span>
  );
}

type Choice =
  | { kind: 'preset'; preset: ProviderPreset }
  | { kind: 'gmail'; preset: ProviderPreset }
  | { kind: 'microsoft'; preset: ProviderPreset }
  | { kind: 'custom' }
  | null;

const available = (p: ProviderPreset) => p.status !== 'planned' && p.status !== 'unsupported';

export function AddAccount({
  onDone,
  onCancel,
  variant = 'settings',
}: {
  onDone: () => void;
  onCancel?: () => void;
  variant?: 'settings' | 'setup';
}) {
  const qc = useQueryClient();
  const catalog = useQuery({ queryKey: qk.providers, queryFn: () => call('getProviderCatalog') });
  const [choice, setChoice] = useState<Choice>(null);
  const [demoBusy, setDemoBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const addDemo = async () => {
    setDemoBusy(true);
    setError(null);
    try {
      await call('createAccount', {
        body: { provider: 'mock', displayName: 'Demo', dataset: 'demo' },
      });
      await qc.invalidateQueries();
      onDone();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setDemoBusy(false);
    }
  };

  if (choice?.kind === 'gmail')
    return <GmailOAuth preset={choice.preset} onBack={() => setChoice(null)} onDone={onDone} />;
  if (choice?.kind === 'microsoft')
    return <MicrosoftOAuth preset={choice.preset} onBack={() => setChoice(null)} onDone={onDone} />;
  if (choice) return <AccountForm choice={choice} onBack={() => setChoice(null)} onDone={onDone} />;

  return (
    <div className={cx('add-account', variant === 'setup' && 'add-account--setup')}>
      {variant === 'settings' ? (
        <p className="settings__lead">
          Choose your mail provider. Passwords and tokens go to the server’s secret store, never
          into its database.
        </p>
      ) : null}
      {catalog.isPending ? <Spinner label="Loading providers" /> : null}
      {catalog.isError ? <Banner tone="danger">{errorMessage(catalog.error)}</Banner> : null}
      <ul className="provider-list">
        {catalog.data?.presets.map((p) => {
          const oauth =
            (p.provider === 'gmail' || p.provider === 'microsoft-graph') &&
            p.authMethods.includes('oauth2');
          const usable = available(p) && (p.provider === 'imap-smtp' || oauth);
          return (
            <li key={p.id}>
              <button
                type="button"
                className="provider"
                disabled={!usable}
                onClick={() =>
                  setChoice(
                    p.provider === 'gmail'
                      ? { kind: 'gmail', preset: p }
                      : p.provider === 'microsoft-graph'
                        ? { kind: 'microsoft', preset: p }
                        : { kind: 'preset', preset: p },
                  )
                }
              >
                <span className="provider__name">{p.name}</span>
                {oauth && usable ? (
                  <span className="provider__hint provider__hint--inline">
                    {p.provider === 'gmail' ? 'Your own OAuth client' : 'Your own app registration'}
                  </span>
                ) : null}
                <span className={cx('status-pill', `status-pill--${p.status}`)}>
                  {STATUS_TEXT[p.status]}
                </span>
              </button>
            </li>
          );
        })}
        <li>
          <button type="button" className="provider" onClick={() => setChoice({ kind: 'custom' })}>
            <Server aria-hidden="true" />
            <span className="provider__name">Other IMAP / SMTP server</span>
            <span className="provider__hint">Enter server details yourself</span>
          </button>
        </li>
        <li>
          <button
            type="button"
            className="provider"
            onClick={() => void addDemo()}
            disabled={demoBusy}
          >
            <FlaskConical aria-hidden="true" />
            <span className="provider__name">Explore with demo data</span>
            <span className="provider__hint">Synthetic mail; nothing connects anywhere</span>
            {demoBusy ? <Spinner size={12} /> : null}
          </button>
        </li>
      </ul>
      {error ? <Banner tone="danger">{error}</Banner> : null}
      {onCancel ? (
        <div className="dialog__actions">
          <Button variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
        </div>
      ) : null}
    </div>
  );
}

function AccountForm({
  choice,
  onBack,
  onDone,
}: {
  choice: Exclude<Choice, null | { kind: 'gmail' } | { kind: 'microsoft' }>;
  onBack: () => void;
  onDone: () => void;
}) {
  const qc = useQueryClient();
  const preset = choice.kind === 'preset' ? choice.preset : null;
  const [displayName, setDisplayName] = useState('');
  const [email, setEmail] = useState('');
  const [username, setUsername] = useState('');
  const [smtpUsername, setSmtpUsername] = useState('');
  const [separateSmtp, setSeparateSmtp] = useState(false);
  const [password, setPassword] = useState('');
  const [imapHost, setImapHost] = useState(preset?.imap?.host ?? '');
  const [imapPort, setImapPort] = useState(String(preset?.imap?.port ?? 993));
  const [imapSec, setImapSec] = useState<TransportSecurity>(preset?.imap?.security ?? 'tls');
  const [smtpHost, setSmtpHost] = useState(preset?.smtp?.host ?? '');
  const [smtpPort, setSmtpPort] = useState(String(preset?.smtp?.port ?? 465));
  const [smtpSec, setSmtpSec] = useState<TransportSecurity>(preset?.smtp?.security ?? 'tls');
  const [allowPrivate, setAllowPrivate] = useState(false);
  const [caPem, setCaPem] = useState('');
  const [testing, setTesting] = useState(false);
  const [result, setResult] = useState<AccountTestResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  // Presets whose provider documents different user names (iCloud) ask only
  // for the address and derive them; the owner can override under Advanced.
  const guidance = guidanceFor(preset?.id);
  const derived = guidance ? deriveUsernames(guidance, email) : null;
  const auth = buildAuth({
    email,
    password,
    username,
    smtpUsername: guidance || separateSmtp ? smtpUsername : '',
    guidance,
  });
  const settings = (): ImapSmtpSettings => ({
    imap: { host: imapHost.trim(), port: Number(imapPort), security: imapSec },
    smtp: { host: smtpHost.trim(), port: Number(smtpPort), security: smtpSec },
    auth,
    allowPrivateNetwork: preset ? false : allowPrivate,
    ...(!preset && caPem.trim() ? { extraCaPem: caPem.trim() } : {}),
  });
  const caError = !preset && caPem.trim() ? checkPem(caPem) : null;

  const test = async (e: FormEvent) => {
    e.preventDefault();
    setTesting(true);
    setError(null);
    setResult(null);
    try {
      setResult(await call('testAccount', { body: settings() }));
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setTesting(false);
    }
  };

  const create = async () => {
    setSaving(true);
    setError(null);
    try {
      await call('createAccount', {
        body: {
          provider: 'imap-smtp',
          presetId: preset?.id ?? null,
          displayName: displayName.trim() || email.trim(),
          emailAddress: email.trim(),
          settings: settings(),
        },
      });
      setPassword('');
      await qc.invalidateQueries({ queryKey: qk.accounts });
      onDone();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const help = preset?.helpUrl ? safeExternalUrl(preset.helpUrl) : null;
  const passwordLabel = preset?.authMethods.includes('app-password') ? 'App password' : 'Password';

  return (
    <form className="account-form" onSubmit={(e) => void test(e)}>
      <button type="button" className="back-link" onClick={onBack}>
        <ArrowLeft aria-hidden="true" /> All providers
      </button>
      <h3 className="settings__h3">{preset ? preset.name : 'Other IMAP / SMTP server'}</h3>
      {preset ? (
        <Banner tone="info">
          <ul className="notes">
            {preset.notes.map((n) => (
              <li key={n}>{n}</li>
            ))}
          </ul>
          {help ? (
            <button type="button" className="text-link" onClick={() => openExternal(help)}>
              How to create an app password{' '}
              <ExternalLink aria-hidden="true" className="inline-icon" />
            </button>
          ) : null}
        </Banner>
      ) : null}
      <div className="form-grid">
        <TextField
          label="Name for this account"
          placeholder="Personal"
          value={displayName}
          onChange={(e) => setDisplayName(e.target.value)}
        />
        <TextField
          label="Email address"
          type="email"
          required
          value={email}
          autoComplete="off"
          onChange={(e) => setEmail(e.target.value)}
        />
        {guidance ? null : (
          <TextField
            label="Username"
            hint="Usually your email address"
            value={username}
            placeholder={email}
            autoComplete="off"
            onChange={(e) => setUsername(e.target.value)}
          />
        )}
        <TextField
          label={passwordLabel}
          type="password"
          required
          value={password}
          autoComplete="new-password"
          hint={
            passwordLabel === 'App password'
              ? 'Created in your provider’s security settings'
              : undefined
          }
          onChange={(e) => setPassword(e.target.value)}
        />
      </div>
      {guidance ? (
        <div className="derived-names">
          <p className="check-row__hint" aria-live="polite" data-testid="derived-names">
            {auth.username && (derived || username.trim()) ? (
              <>
                Signs in to incoming mail as <code>{auth.username}</code>
                {auth.imapUsernameFallback ? (
                  <>
                    {' '}
                    (or <code>{auth.imapUsernameFallback}</code>, tried once if that isn’t accepted)
                  </>
                ) : null}{' '}
                and sends as <code>{auth.smtpUsername ?? auth.username}</code>.
              </>
            ) : (
              'Your user names are derived from your email address.'
            )}
          </p>
          <details className="advanced" open={username || smtpUsername ? true : undefined}>
            <summary>Advanced: user names</summary>
            <div className="advanced__body">
              <p className="check-row__hint">
                Leave these empty to use the names above. A user name you type is used exactly as
                typed, with no second attempt.
              </p>
              <div className="form-grid">
                <TextField
                  label="Incoming mail (IMAP) user name"
                  value={username}
                  placeholder={derived?.imap ?? ''}
                  autoComplete="off"
                  onChange={(e) => setUsername(e.target.value)}
                />
                <TextField
                  label="Outgoing mail (SMTP) user name"
                  value={smtpUsername}
                  placeholder={derived?.smtp ?? ''}
                  autoComplete="off"
                  onChange={(e) => setSmtpUsername(e.target.value)}
                />
              </div>
            </div>
          </details>
        </div>
      ) : null}
      {!preset ? (
        <div className="separate-smtp">
          <label className="check-row">
            <input
              type="checkbox"
              checked={separateSmtp}
              onChange={(e) => setSeparateSmtp(e.target.checked)}
            />
            <span>
              Use a different user name for sending
              <span className="check-row__hint">
                Only if your provider gives a separate user name for outgoing mail (SMTP).
              </span>
            </span>
          </label>
          {separateSmtp ? (
            <TextField
              label="User name for sending (SMTP)"
              value={smtpUsername}
              placeholder={(username || email).trim()}
              autoComplete="off"
              onChange={(e) => setSmtpUsername(e.target.value)}
            />
          ) : null}
        </div>
      ) : null}
      {!preset ? (
        <fieldset className="server-fields">
          <legend>Servers</legend>
          <div className="server-row">
            <TextField
              label="IMAP host"
              required
              value={imapHost}
              onChange={(e) => setImapHost(e.target.value)}
            />
            <TextField
              label="Port"
              inputMode="numeric"
              required
              value={imapPort}
              onChange={(e) => setImapPort(e.target.value)}
            />
            <SecuritySelect label="IMAP security" value={imapSec} onChange={setImapSec} />
          </div>
          <div className="server-row">
            <TextField
              label="SMTP host"
              required
              value={smtpHost}
              onChange={(e) => setSmtpHost(e.target.value)}
            />
            <TextField
              label="Port"
              inputMode="numeric"
              required
              value={smtpPort}
              onChange={(e) => setSmtpPort(e.target.value)}
            />
            <SecuritySelect label="SMTP security" value={smtpSec} onChange={setSmtpSec} />
          </div>
          <label className="check-row">
            <input
              type="checkbox"
              checked={allowPrivate}
              onChange={(e) => setAllowPrivate(e.target.checked)}
            />
            <span>
              Allow a server on this computer or local network
              <span className="check-row__hint">
                Only for a mail server you run yourself. Encryption is still required.
              </span>
            </span>
          </label>
          <details className="advanced" open={caPem.length > 0 || undefined}>
            <summary>Trust a private certificate authority (optional)</summary>
            <div className="advanced__body">
              <p className="check-row__hint">
                For a mail server whose certificate comes from your own CA. It’s trusted for this
                account only. Certificates and host names are still checked; there’s no way to skip
                verification.
              </p>
              <div className={cx('ui-field', caError && 'has-error')}>
                <label className="ui-field__label" htmlFor="ca-pem">
                  CA certificate (PEM)
                </label>
                <textarea
                  id="ca-pem"
                  className="ui-input pem-input"
                  rows={5}
                  spellCheck={false}
                  placeholder={'-----BEGIN CERTIFICATE-----\n…\n-----END CERTIFICATE-----'}
                  value={caPem}
                  aria-invalid={caError ? true : undefined}
                  aria-describedby={caError ? 'ca-pem-err' : undefined}
                  onChange={(e) => setCaPem(e.target.value)}
                />
                {caError ? (
                  <span id="ca-pem-err" className="ui-field__error">
                    {caError}
                  </span>
                ) : null}
              </div>
            </div>
          </details>
        </fieldset>
      ) : null}

      {result && !result.ok && firstFailure(result) ? (
        <Banner tone="danger" icon={<TriangleExclamationPoint />} role="alert">
          {STEP_FAILURE[firstFailure(result) ?? 'resolve']}
        </Banner>
      ) : null}
      {result ? (
        <ol className="test-steps" aria-label="Connection test">
          {result.steps.map((s) => (
            <li key={s.name} className={cx('test-step', s.ok ? 'is-ok' : 'is-fail')}>
              <span className="test-step__icon" aria-hidden="true">
                {s.ok ? <Check /> : <X />}
              </span>
              <span className="test-step__text">
                {STEP_TEXT[s.name]}
                <span className="ui-visually-hidden">{s.ok ? ': passed' : ': failed'}</span>
                {s.message ? <span className="test-step__msg">{s.message}</span> : null}
                {s.tls ? <TlsLine tls={s.tls} /> : null}
              </span>
            </li>
          ))}
        </ol>
      ) : null}
      {error ? (
        <Banner tone="danger" icon={<TriangleExclamationPoint />}>
          {error}
        </Banner>
      ) : null}
      <div className="dialog__actions">
        <Button
          type="submit"
          variant={result?.ok ? 'secondary' : 'primary'}
          disabled={testing || !email || !password || !!caError}
        >
          {testing ? <Spinner size={12} /> : null}
          {result ? 'Test again' : 'Test connection'}
        </Button>
        {result?.ok ? (
          <Button variant="primary" onClick={() => void create()} disabled={saving}>
            {saving ? <Spinner size={12} /> : null}
            Add account
          </Button>
        ) : null}
      </div>
      <p className="settings__fine">
        Testing never sends mail. Plain-text connections and invalid certificates are always
        refused.
      </p>
    </form>
  );
}

function SecuritySelect({
  label,
  value,
  onChange,
}: {
  label: string;
  value: TransportSecurity;
  onChange: (v: TransportSecurity) => void;
}) {
  return (
    <div className="ui-field">
      <label className="ui-field__label">
        {label}
        <select
          className="ui-input select"
          value={value}
          onChange={(e) => onChange(e.target.value as TransportSecurity)}
        >
          <option value="tls">TLS</option>
          <option value="starttls">STARTTLS (required)</option>
        </select>
      </label>
    </div>
  );
}

/** Light check of a pasted CA: PEM certificate blocks only, within the contract's size limit. */
export function checkPem(pem: string): string | null {
  const t = pem.trim();
  if (t.length > 65_536) return 'That’s too long for a CA certificate (64 KB at most).';
  if (!/^-----BEGIN CERTIFICATE-----[\s\S]+?-----END CERTIFICATE-----$/.test(t))
    return 'Paste one or more PEM certificates, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.';
  if (/PRIVATE KEY/.test(t)) return 'That contains a private key. Paste only the CA certificate.';
  return null;
}

/* ------------------------------------------------------------------ gmail */

const POLL_STEPS = [1000, 1500, 2250, 3400, 5000];

type OAuthPhase =
  | { kind: 'intro' }
  | { kind: 'authorize'; auth: OAuthAuthorization; opened: boolean }
  | { kind: 'result'; auth: OAuthAuthorization };

/**
 * Gmail through the owner's own OAuth client. Nothing is brokered by the
 * project: the owner registers a client, the server keeps its secret, and the
 * provider redirects to the server's loopback callback.
 */
export function GmailOAuth({
  preset,
  account,
  onBack,
  onDone,
}: {
  preset: ProviderPreset;
  /** Renew this account's sign-in instead of adding an account. */
  account?: Account;
  onBack: () => void;
  onDone: () => void;
}) {
  const qc = useQueryClient();
  const [clientId, setClientId] = useState('');
  const [clientSecret, setClientSecret] = useState('');
  const [phase, setPhase] = useState<OAuthPhase>({ kind: 'intro' });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [displayName, setDisplayName] = useState('Gmail');

  // Poll with backoff while the owner is on the consent screen.
  const pollingId = phase.kind === 'authorize' && phase.opened ? phase.auth.authorizationId : null;
  useEffect(() => {
    if (!pollingId) return;
    let stopped = false;
    let attempt = 0;
    let timer: ReturnType<typeof setTimeout>;
    const ctrl = new AbortController();
    const tick = async () => {
      try {
        const a = await call('getOAuthAuthorization', {
          params: { authorizationId: pollingId },
          signal: ctrl.signal,
        });
        if (stopped) return;
        if (a.status !== 'pending') {
          setPhase({ kind: 'result', auth: a });
          return;
        }
      } catch (e) {
        if (stopped) return;
        if (isApiError(e, 'not_found')) {
          setPhase({
            kind: 'result',
            auth: { ...(phaseRef.current as { auth: OAuthAuthorization }).auth, status: 'expired' },
          });
          return;
        }
      }
      attempt += 1;
      timer = setTimeout(() => void tick(), POLL_STEPS[Math.min(attempt, POLL_STEPS.length - 1)]);
    };
    timer = setTimeout(() => void tick(), POLL_STEPS[0]);
    return () => {
      stopped = true;
      ctrl.abort();
      clearTimeout(timer);
    };
  }, [pollingId]);
  const phaseRef = useRef(phase);
  phaseRef.current = phase;

  const start = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const auth = await call('startOAuth', {
        body: {
          provider: 'gmail',
          clientId: clientId.trim(),
          ...(clientSecret.trim() ? { clientSecret: clientSecret.trim() } : {}),
        },
      });
      // The secret now lives only in the server's secret store.
      setClientSecret('');
      setPhase({ kind: 'authorize', auth, opened: false });
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const open = (auth: OAuthAuthorization) => {
    const url = safeExternalUrl(auth.authorizationUrl);
    if (!url || url.protocol !== 'https:') {
      setError('The server returned an unexpected sign-in address, so it wasn’t opened.');
      return;
    }
    openExternal(url);
    setPhase({ kind: 'authorize', auth, opened: true });
  };

  const create = async (auth: OAuthAuthorization) => {
    setBusy(true);
    setError(null);
    try {
      if (account) {
        await reauthorize(qc, account, {
          provider: 'gmail',
          authorizationId: auth.authorizationId,
        });
      } else {
        await call('createAccount', {
          body: {
            provider: 'gmail',
            authorizationId: auth.authorizationId,
            displayName: displayName.trim() || 'Gmail',
          },
        });
        await qc.invalidateQueries({ queryKey: qk.accounts });
      }
      onDone();
    } catch (err) {
      if (account && offerReauth(err)) return;
      // The server drops an authorization it refused; sign in again from the start.
      if (account && (isApiError(err, 'conflict') || isApiError(err, 'not_found')))
        setPhase({ kind: 'intro' });
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const restart = () => {
    setPhase({ kind: 'intro' });
    setError(null);
  };

  const redirect = phase.kind === 'intro' ? null : phase.auth.redirectUri;
  const loopbackRedirect = redirect ? isLoopbackUrl(redirect) : false;
  const remoteHere = !isLoopbackHost(location.hostname);

  return (
    <div className="account-form oauth">
      <button type="button" className="back-link" onClick={onBack}>
        <ArrowLeft aria-hidden="true" /> {account ? 'Accounts' : 'All providers'}
      </button>
      <h3 className="settings__h3">
        {account
          ? `Re-authorise ${account.displayName}`
          : `${preset.name} with your own OAuth client`}
      </h3>
      {account ? <OAuthReauthLead account={account} provider="Google" /> : null}

      {phase.kind === 'intro' ? (
        <form className="oauth__form" onSubmit={(e) => void start(e)} method="post">
          <p className="settings__lead">
            {PRODUCT_NAME} has no OAuth client of its own: no company sits between you and Google.
            You create one in your own Google Cloud project, once.
          </p>
          <ol className="guide-steps">
            <li>In Google Cloud, create a project and enable the Gmail API.</li>
            <li>Set up the OAuth consent screen and add your own address as a test user.</li>
            <li>
              Create an OAuth client ID
              {remoteHere
                ? ' (type “Web application”)'
                : ' (type “Desktop app” to sign in on this computer)'}
              , then paste its ID (and secret, if it has one) here.
            </li>
            <li>Next you’ll get the exact redirect URI this server uses before signing in.</li>
          </ol>
          <div className="form-grid">
            <TextField
              label="Client ID"
              required
              value={clientId}
              autoComplete="off"
              spellCheck={false}
              placeholder="1234567890-abc.apps.googleusercontent.com"
              onChange={(e) => setClientId(e.target.value)}
            />
            <TextField
              label="Client secret"
              type="password"
              hint="If your client has one. Kept in the server’s secret store."
              value={clientSecret}
              autoComplete="new-password"
              onChange={(e) => setClientSecret(e.target.value)}
            />
          </div>
          {preset.notes.length ? (
            <ul className="notes notes--muted">
              {preset.notes.map((n) => (
                <li key={n}>{n}</li>
              ))}
            </ul>
          ) : null}
          <div className="dialog__actions">
            <Button type="submit" variant="primary" disabled={busy || clientId.trim().length < 8}>
              {busy ? <Spinner size={12} /> : null}
              Continue
            </Button>
          </div>
        </form>
      ) : null}

      {phase.kind === 'authorize' ? (
        <div className="oauth__authorize">
          <ol className="guide-steps oauth__steps">
            <li>
              <span className="oauth__step-title">
                {loopbackRedirect
                  ? 'The redirect URI for your OAuth client'
                  : 'Add this redirect URI to your OAuth client'}
              </span>
              <div className="command-block">
                <code aria-label="Redirect URI">{phase.auth.redirectUri}</code>
                <CopyButton text={phase.auth.redirectUri} variant="ghost" />
              </div>
              <span className="check-row__hint">
                {loopbackRedirect
                  ? 'A “Desktop app” client needs nothing more: Google accepts this loopback address without registering it. A “Web application” client needs it, exactly as shown, under Authorized redirect URIs.'
                  : 'Exactly as shown, under Authorized redirect URIs. Google may take a few minutes to apply it.'}
              </span>
            </li>
            <li>
              <span className="oauth__step-title">Sign in with Google and allow access</span>
              {loopbackRedirect && remoteHere ? (
                <Banner tone="warning">
                  Do this in a browser on the computer running {PRODUCT_NAME}: Google sends you back
                  to {new URL(phase.auth.redirectUri).host}, which only that computer can receive.
                </Banner>
              ) : null}
              <div className="row-actions">
                <Button
                  variant={phase.opened ? 'secondary' : 'primary'}
                  icon={<ExternalLink />}
                  onClick={() => open(phase.auth)}
                >
                  {phase.opened ? 'Open Google sign-in again' : 'Open Google sign-in'}
                </Button>
                <Button variant="ghost" onClick={restart}>
                  Start over
                </Button>
              </div>
              {phase.opened ? (
                <p className="oauth__waiting" role="status">
                  <Spinner size={11} /> Waiting for Google. This continues by itself once you allow
                  access.
                </p>
              ) : null}
            </li>
          </ol>
        </div>
      ) : null}

      {phase.kind === 'result' ? (
        phase.auth.status === 'complete' && account ? (
          <OAuthReauthResult
            account={account}
            auth={phase.auth}
            provider="Google"
            busy={busy}
            onConfirm={() => void create(phase.auth)}
            onRestart={restart}
          />
        ) : phase.auth.status === 'complete' ? (
          <div className="oauth__result">
            <Banner tone="success" icon={<Check />} role="status">
              Authorized <strong>{phase.auth.emailAddress ?? 'your mailbox'}</strong>.
            </Banner>
            <TextField
              label="Name for this account"
              value={displayName}
              onChange={(e) => setDisplayName(e.target.value)}
            />
            <div className="dialog__actions">
              <Button variant="primary" onClick={() => void create(phase.auth)} disabled={busy}>
                {busy ? <Spinner size={12} /> : null}
                Add account
              </Button>
            </div>
          </div>
        ) : (
          <div className="oauth__result">
            <Banner tone={phase.auth.status === 'expired' ? 'warning' : 'danger'} role="alert">
              {phase.auth.status === 'denied'
                ? 'Access wasn’t granted on Google’s consent screen, so nothing was connected.'
                : phase.auth.status === 'expired'
                  ? 'The sign-in took too long and expired. Nothing was connected.'
                  : `Google sign-in didn’t complete. ${phase.auth.message ?? ''}`}
            </Banner>
            <div className="dialog__actions">
              <Button variant="primary" onClick={restart}>
                Start again
              </Button>
            </div>
          </div>
        )
      ) : null}
      {error ? (
        <Banner tone="danger" role="alert">
          {error}
        </Banner>
      ) : null}
    </div>
  );
}

function isLoopbackUrl(u: string): boolean {
  try {
    return isLoopbackHost(new URL(u).hostname);
  } catch {
    return false;
  }
}
