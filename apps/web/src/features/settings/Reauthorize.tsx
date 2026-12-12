import type { Account, ProviderPreset } from '@offtray/contracts';
import { Banner, Button, Spinner, TextField } from '@offtray/ui';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowLeft, ExternalLink } from 'lucide-react';
import { type FormEvent, useState } from 'react';
import { call, errorMessage } from '../../api/client';
import { qk } from '../../api/queries';
import { PRODUCT_NAME } from '../../app/identity';
import { openExternal, safeExternalUrl } from '../../lib/shell';
import { offerReauth } from '../overlays/reauth';
import { GmailOAuth } from './AddAccount';
import { MicrosoftOAuth } from './MicrosoftOAuth';
import { KEPT_ON_REAUTH, reauthorize } from './reauthorizeShared';

/**
 * Gives an existing account new credentials and keeps everything held for it:
 * a new (app) password for IMAP/SMTP, or the OAuth flow again for Gmail and
 * Microsoft. Reuses the add-account flows; the server only accepts the
 * account's own mailbox.
 */
export function Reauthorize({
  account,
  onDone,
  onCancel,
}: {
  account: Account;
  onDone: () => void;
  onCancel: () => void;
}) {
  const catalog = useQuery({ queryKey: qk.providers, queryFn: () => call('getProviderCatalog') });

  if (account.provider === 'mock') {
    return (
      <div className="account-form">
        <BackLink onClick={onCancel} />
        <Banner tone="info">This demo account has no sign-in to renew.</Banner>
      </div>
    );
  }
  if (catalog.isPending) return <Spinner label="Loading providers" />;

  const presets = catalog.data?.presets ?? [];
  const own = presets.find((p) => p.id === account.presetId && p.provider === account.provider);

  if (account.provider === 'imap-smtp') {
    return (
      <ImapReauthorize account={account} preset={own ?? null} onDone={onDone} onCancel={onCancel} />
    );
  }

  const preset = own ?? presets.find((p) => p.provider === account.provider);
  if (!preset) {
    return (
      <div className="account-form">
        <BackLink onClick={onCancel} />
        <Banner tone="danger" role="alert">
          {catalog.isError
            ? errorMessage(catalog.error)
            : 'This server doesn’t offer this provider any more.'}
        </Banner>
      </div>
    );
  }
  return account.provider === 'gmail' ? (
    <GmailOAuth preset={preset} account={account} onBack={onCancel} onDone={onDone} />
  ) : (
    <MicrosoftOAuth preset={preset} account={account} onBack={onCancel} onDone={onDone} />
  );
}

function BackLink({ onClick }: { onClick: () => void }) {
  return (
    <button type="button" className="back-link" onClick={onClick}>
      <ArrowLeft aria-hidden="true" /> Accounts
    </button>
  );
}

/** A new password (or app password) for an IMAP/SMTP account; address and servers stay. */
function ImapReauthorize({
  account,
  preset,
  onDone,
  onCancel,
}: {
  account: Account;
  preset: ProviderPreset | null;
  onDone: () => void;
  onCancel: () => void;
}) {
  const qc = useQueryClient();
  const [password, setPassword] = useState('');
  const [changeSmtp, setChangeSmtp] = useState(false);
  const [smtpUsername, setSmtpUsername] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const appPassword = preset?.authMethods.includes('app-password') ?? false;
  const help = appPassword && preset?.helpUrl ? safeExternalUrl(preset.helpUrl) : null;
  const ready = password.length > 0 && (!changeSmtp || smtpUsername.trim().length > 0);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready) return;
    setBusy(true);
    setError(null);
    try {
      await reauthorize(qc, account, {
        provider: 'imap-smtp',
        password,
        ...(changeSmtp ? { smtpUsername: smtpUsername.trim() } : {}),
      });
      setPassword('');
      onDone();
    } catch (err) {
      if (offerReauth(err)) return;
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="account-form" onSubmit={(e) => void submit(e)} method="post">
      <BackLink onClick={onCancel} />
      <h3 className="settings__h3">Re-authorise {account.displayName}</h3>
      <p className="settings__lead" data-testid="reauth-lead">
        Enter the {appPassword ? 'new app password' : 'new password'} for{' '}
        <strong>{account.emailAddress}</strong>. {PRODUCT_NAME} checks it with the mail server
        before saving it, and keeps everything it holds for this account: {KEPT_ON_REAUTH}.
      </p>
      {help ? (
        <Banner tone="info">
          <button type="button" className="text-link" onClick={() => openExternal(help)}>
            How to create an app password{' '}
            <ExternalLink aria-hidden="true" className="inline-icon" />
          </button>
        </Banner>
      ) : null}
      {/* Lets password managers file the new password under the right address. */}
      <input
        type="text"
        name="username"
        value={account.emailAddress}
        autoComplete="username"
        readOnly
        hidden
      />
      <div className="form-grid">
        <TextField
          label={appPassword ? 'App password' : 'Password'}
          type="password"
          required
          value={password}
          autoComplete="new-password"
          hint={appPassword ? 'Created in your provider’s security settings' : undefined}
          onChange={(e) => setPassword(e.target.value)}
        />
      </div>
      <div className="separate-smtp">
        <label className="check-row">
          <input
            type="checkbox"
            checked={changeSmtp}
            onChange={(e) => setChangeSmtp(e.target.checked)}
          />
          <span>
            Change the user name for sending
            <span className="check-row__hint">
              Only if your provider gave you a new user name for outgoing mail (SMTP). Otherwise the
              current one is kept.
            </span>
          </span>
        </label>
        {changeSmtp ? (
          <TextField
            label="User name for sending (SMTP)"
            required
            value={smtpUsername}
            autoComplete="off"
            onChange={(e) => setSmtpUsername(e.target.value)}
          />
        ) : null}
      </div>
      {error ? (
        <Banner tone="danger" role="alert">
          {error}
        </Banner>
      ) : null}
      <div className="dialog__actions">
        <Button variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
        <Button type="submit" variant="primary" disabled={busy || !ready}>
          {busy ? <Spinner size={12} /> : null}
          Re-authorise
        </Button>
      </div>
      <p className="settings__fine">
        The password goes to the server’s secret store. Plain-text connections and invalid
        certificates are always refused.
      </p>
    </form>
  );
}
