import {
  type Account,
  MicrosoftTenant,
  type OAuthAuthorization,
  type ProviderPreset,
} from '@offtray/contracts';
import { Banner, Button, Spinner, TextField } from '@offtray/ui';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowLeft, Check, ExternalLink } from 'lucide-react';
import { type FormEvent, useEffect, useRef, useState } from 'react';
import { call, errorMessage, isApiError } from '../../api/client';
import { qk } from '../../api/queries';
import { PRODUCT_NAME } from '../../app/identity';
import { isLoopbackHost } from '../../lib/origins';
import { openExternal, safeExternalUrl } from '../../lib/shell';
import { offerReauth } from '../overlays/reauth';
import { CopyButton } from '../setup/shared';
import { OAuthReauthLead, OAuthReauthResult, reauthorize } from './reauthorizeShared';

const POLL_STEPS = [1000, 1500, 2250, 3400, 5000];

/** Application (client) IDs are GUIDs. */
const CLIENT_ID = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;

/** "Supported account types" of the owner's app registration, as a tenant. */
type Audience = 'consumers' | 'organizations' | 'common' | 'tenant';

const AUDIENCES: { value: Audience; label: string }[] = [
  { value: 'consumers', label: 'Personal Microsoft accounts (Outlook.com, Hotmail, Live)' },
  { value: 'organizations', label: 'Work or school accounts (any organization)' },
  { value: 'common', label: 'Both personal and work or school accounts' },
  { value: 'tenant', label: 'Only my organization (a single tenant)' },
];

type Phase =
  | { kind: 'intro' }
  | { kind: 'authorize'; auth: OAuthAuthorization; opened: boolean }
  | { kind: 'result'; auth: OAuthAuthorization };

/**
 * The URI to register with Microsoft. Microsoft ignores the port of a
 * `http://127.0.0.1` redirect URI when matching, so a loopback URI is
 * registered without one and keeps working if the server's port changes.
 */
export function registeredRedirectUri(uri: string): string {
  try {
    const url = new URL(uri);
    if (url.protocol !== 'http:') return uri;
    url.port = '';
    return url.href;
  } catch {
    return uri;
  }
}

function isLoopbackUrl(u: string): boolean {
  try {
    return isLoopbackHost(new URL(u).hostname);
  } catch {
    return false;
  }
}

/**
 * Outlook.com, Hotmail, Live and Microsoft 365 through the owner's own
 * Microsoft Entra app registration (a public client: no secret). Nothing is
 * brokered by the project; the owner signs in on Microsoft's page in the
 * system browser and Microsoft redirects to the server's callback.
 */
export function MicrosoftOAuth({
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
  const [audience, setAudience] = useState<Audience>('consumers');
  const [tenantText, setTenantText] = useState('');
  const [phase, setPhase] = useState<Phase>({ kind: 'intro' });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [displayName, setDisplayName] = useState('Outlook');
  const redirect = useQuery({
    queryKey: ['oauth-redirect'],
    queryFn: () => call('getOAuthRedirect'),
  });

  const phaseRef = useRef(phase);
  phaseRef.current = phase;

  // Poll with backoff while the owner is on Microsoft's sign-in page.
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
          const current = phaseRef.current;
          if (current.kind !== 'intro')
            setPhase({ kind: 'result', auth: { ...current.auth, status: 'expired' } });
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

  const tenant = audience === 'tenant' ? tenantText.trim() : audience;
  const tenantOk = MicrosoftTenant.safeParse(tenant).success;
  const clientIdOk = CLIENT_ID.test(clientId.trim());

  const start = async (e: FormEvent) => {
    e.preventDefault();
    if (!clientIdOk || !tenantOk) return;
    setBusy(true);
    setError(null);
    try {
      const auth = await call('startOAuth', {
        body: { provider: 'microsoft-graph', clientId: clientId.trim(), tenant },
      });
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
          provider: 'microsoft-graph',
          authorizationId: auth.authorizationId,
        });
      } else {
        await call('createAccount', {
          body: {
            provider: 'microsoft-graph',
            authorizationId: auth.authorizationId,
            displayName: displayName.trim() || 'Outlook',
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

  const serverRedirect =
    phase.kind === 'intro' ? (redirect.data?.redirectUri ?? null) : phase.auth.redirectUri;
  const toRegister = serverRedirect ? registeredRedirectUri(serverRedirect) : null;
  const loopback = serverRedirect ? isLoopbackUrl(serverRedirect) : false;
  const remoteHere = !isLoopbackHost(location.hostname);

  const redirectBlock = toRegister ? (
    <>
      <div className="command-block">
        <code aria-label="Redirect URI to register">{toRegister}</code>
        <CopyButton text={toRegister} variant="ghost" />
      </div>
      <span className="check-row__hint">
        {loopback
          ? 'Microsoft matches this loopback address on any port, so it is registered without one. The Entra admin center doesn’t accept http://127.0.0.1 in its form: open the app’s Manifest and add it to publicClient.redirectUris, then save.'
          : 'Exactly as shown, as a redirect URI of the “Mobile and desktop applications” platform.'}
      </span>
    </>
  ) : null;

  return (
    <div className="account-form oauth">
      <button type="button" className="back-link" onClick={onBack}>
        <ArrowLeft aria-hidden="true" /> {account ? 'Accounts' : 'All providers'}
      </button>
      <h3 className="settings__h3">
        {account
          ? `Re-authorise ${account.displayName}`
          : `${preset.name} with your own app registration`}
      </h3>
      {account ? <OAuthReauthLead account={account} provider="Microsoft" /> : null}

      {phase.kind === 'intro' ? (
        <form className="oauth__form" onSubmit={(e) => void start(e)} method="post">
          <p className="settings__lead">
            {PRODUCT_NAME} has no Microsoft app of its own: no company sits between you and
            Microsoft. You register one in Microsoft Entra, once. It needs no client secret, and{' '}
            {PRODUCT_NAME} never asks for your Microsoft password.
          </p>
          <ol className="guide-steps">
            <li>
              In the Microsoft Entra admin center, open App registrations and choose New
              registration
              {preset.helpUrl ? (
                <>
                  {' '}
                  (
                  <a href={preset.helpUrl} target="_blank" rel="noopener noreferrer">
                    Microsoft’s guide
                  </a>
                  )
                </>
              ) : null}
              . Pick the supported account types you need.
            </li>
            <li>
              Under Authentication, add the “Mobile and desktop applications” platform (not “Web”,
              not “Single-page application”) with this redirect URI:
              {redirect.isPending ? <Spinner size={11} label="Loading the redirect URI" /> : null}
              {redirect.isError ? (
                <Banner tone="warning">
                  The redirect URI couldn’t be loaded. It is shown after you continue.
                </Banner>
              ) : null}
              {redirectBlock}
            </li>
            <li>
              Copy the Application (client) ID from the app’s Overview and paste it here, with the
              same account types.
            </li>
          </ol>
          <div className="form-grid">
            <TextField
              label="Application (client) ID"
              required
              value={clientId}
              autoComplete="off"
              spellCheck={false}
              placeholder="00000000-0000-0000-0000-000000000000"
              error={
                clientId.trim() && !clientIdOk
                  ? 'An application ID looks like 00000000-0000-0000-0000-000000000000.'
                  : undefined
              }
              onChange={(e) => setClientId(e.target.value)}
            />
            <div className="ui-field">
              <label className="ui-field__label">
                Supported account types
                <select
                  className="ui-input select"
                  value={audience}
                  onChange={(e) => setAudience(e.target.value as Audience)}
                >
                  {AUDIENCES.map((a) => (
                    <option key={a.value} value={a.value}>
                      {a.label}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            {audience === 'tenant' ? (
              <TextField
                label="Tenant ID or domain"
                required
                value={tenantText}
                autoComplete="off"
                spellCheck={false}
                placeholder="contoso.onmicrosoft.com"
                error={
                  tenantText.trim() && !tenantOk
                    ? 'Enter the Directory (tenant) ID or a verified domain.'
                    : undefined
                }
                onChange={(e) => setTenantText(e.target.value)}
              />
            ) : null}
          </div>
          {preset.notes.length ? (
            <ul className="notes notes--muted">
              {preset.notes.map((n) => (
                <li key={n}>{n}</li>
              ))}
            </ul>
          ) : null}
          <div className="dialog__actions">
            <Button type="submit" variant="primary" disabled={busy || !clientIdOk || !tenantOk}>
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
                The redirect URI registered in your app (Mobile and desktop applications)
              </span>
              {redirectBlock}
            </li>
            <li>
              <span className="oauth__step-title">Sign in with Microsoft and allow access</span>
              {loopback && remoteHere ? (
                <Banner tone="warning">
                  Do this in a browser on the computer running {PRODUCT_NAME}: Microsoft sends you
                  back to {new URL(phase.auth.redirectUri).host}, which only that computer can
                  receive.
                </Banner>
              ) : null}
              <div className="row-actions">
                <Button
                  variant={phase.opened ? 'secondary' : 'primary'}
                  icon={<ExternalLink />}
                  onClick={() => open(phase.auth)}
                >
                  {phase.opened ? 'Open Microsoft sign-in again' : 'Open Microsoft sign-in'}
                </Button>
                <Button variant="ghost" onClick={restart}>
                  Start over
                </Button>
              </div>
              {phase.opened ? (
                <p className="oauth__waiting" role="status">
                  <Spinner size={11} /> Waiting for Microsoft. This continues by itself once you
                  allow access.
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
            provider="Microsoft"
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
                ? 'Access wasn’t granted on Microsoft’s sign-in page, so nothing was connected. For a work or school account, an administrator may have to approve the app first (admin consent).'
                : phase.auth.status === 'expired'
                  ? 'The sign-in took too long and expired. Nothing was connected.'
                  : `Microsoft sign-in didn’t complete. ${phase.auth.message ?? ''}`}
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
