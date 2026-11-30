import type {
  AccountTestResult,
  ImapSmtpSettings,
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
import { type FormEvent, useState } from 'react';
import { call, errorMessage } from '../../api/client';
import { qk } from '../../api/queries';
import { cx } from '../../lib/cx';
import { openExternal, safeExternalUrl } from '../../lib/shell';

const STATUS_TEXT: Record<ProviderPreset['status'], string> = {
  'live-tested': 'Tested with the live service',
  'fixture-tested': 'Tested against recorded protocol fixtures',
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

type Choice = { kind: 'preset'; preset: ProviderPreset } | { kind: 'custom' } | null;

export function AddAccount({ onDone, onCancel }: { onDone: () => void; onCancel?: () => void }) {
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

  if (choice) return <AccountForm choice={choice} onBack={() => setChoice(null)} onDone={onDone} />;

  return (
    <div className="add-account">
      <p className="settings__lead">
        Choose your mail provider. Your password is stored in the system keychain, never in the
        database.
      </p>
      {catalog.isPending ? <Spinner label="Loading providers" /> : null}
      {catalog.isError ? <Banner tone="danger">{errorMessage(catalog.error)}</Banner> : null}
      <ul className="provider-list">
        {catalog.data?.presets.map((p) => {
          const available =
            p.status !== 'planned' && p.status !== 'unsupported' && p.provider === 'imap-smtp';
          return (
            <li key={p.id}>
              <button
                type="button"
                className="provider"
                disabled={!available}
                onClick={() => setChoice({ kind: 'preset', preset: p })}
              >
                <span className="provider__name">{p.name}</span>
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
            <span className="provider__name">Demo data</span>
            <span className="provider__hint">Synthetic mail, nothing leaves this computer</span>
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
  choice: Exclude<Choice, null>;
  onBack: () => void;
  onDone: () => void;
}) {
  const qc = useQueryClient();
  const preset = choice.kind === 'preset' ? choice.preset : null;
  const [displayName, setDisplayName] = useState('');
  const [email, setEmail] = useState('');
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [imapHost, setImapHost] = useState(preset?.imap?.host ?? '');
  const [imapPort, setImapPort] = useState(String(preset?.imap?.port ?? 993));
  const [imapSec, setImapSec] = useState<TransportSecurity>(preset?.imap?.security ?? 'tls');
  const [smtpHost, setSmtpHost] = useState(preset?.smtp?.host ?? '');
  const [smtpPort, setSmtpPort] = useState(String(preset?.smtp?.port ?? 465));
  const [smtpSec, setSmtpSec] = useState<TransportSecurity>(preset?.smtp?.security ?? 'tls');
  const [allowPrivate, setAllowPrivate] = useState(false);
  const [testing, setTesting] = useState(false);
  const [result, setResult] = useState<AccountTestResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const settings = (): ImapSmtpSettings => ({
    imap: { host: imapHost.trim(), port: Number(imapPort), security: imapSec },
    smtp: { host: smtpHost.trim(), port: Number(smtpPort), security: smtpSec },
    auth: { type: 'password', username: (username || email).trim(), password },
    allowPrivateNetwork: preset ? false : allowPrivate,
  });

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
        <TextField
          label="Username"
          hint="Usually your email address"
          value={username}
          placeholder={email}
          autoComplete="off"
          onChange={(e) => setUsername(e.target.value)}
        />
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
        </fieldset>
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
          disabled={testing || !email || !password}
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
