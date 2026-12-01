import type { Passkey } from '@offtray/contracts';
import { Banner, Button, Spinner, TextField } from '@offtray/ui';
import { useQueryClient } from '@tanstack/react-query';
import { Fingerprint, Info, KeyRound } from 'lucide-react';
import { type FormEvent, useState } from 'react';
import { offerReauth } from '../overlays/reauth';
import { call, errorMessage, isApiError, setCsrfToken } from '../../api/client';
import { qk } from '../../api/queries';
import { PRODUCT_NAME } from '../../app/identity';
import { defaultDeviceName } from '../../lib/codes';
import { isMacShell } from '../../lib/shell';
import {
  createPasskey,
  type PasskeyUnavailableReason,
  webauthnErrorMessage,
} from '../../lib/webauthn';
import { usePasskeySupport } from './queries';
import { Note } from './shared';

const REASON: Record<PasskeyUnavailableReason, { title: string; body: string }> = {
  'ip-address': {
    title: 'Passkeys need a domain name',
    body: `This page is open at an IP address (${typeof location !== 'undefined' ? location.hostname : ''}), which is normal for a server on this computer, but browsers only create passkeys for named, secure addresses.`,
  },
  insecure: {
    title: 'Passkeys need HTTPS',
    body: 'This page isn’t served over HTTPS, so your browser won’t create a passkey here. That’s expected before remote access is set up.',
  },
  origin: {
    title: 'Passkeys need this server’s registered HTTPS address',
    body: `This page is open at ${typeof location !== 'undefined' ? location.host : ''}, which isn’t an address registered for passkeys. Register an HTTPS address with a relying-party ID under Settings › Hosting, then sign in there.`,
  },
  unsupported: {
    title: 'This window can’t create passkeys',
    body: isMacShell()
      ? `The ${PRODUCT_NAME} desktop app signs itself in, so it doesn’t need one.`
      : 'This browser doesn’t offer passkeys.',
  },
};

/** Explains, without alarm, why passkeys aren't offered here and how to add one later. */
export function PasskeyUnavailable({ reason }: { reason: PasskeyUnavailableReason }) {
  const r = REASON[reason];
  return (
    <Note icon={<Info />}>
      <strong>{r.title}.</strong> {r.body} You can add a passkey later: open {PRODUCT_NAME} at its
      HTTPS address and choose Settings › Devices &amp; security › Add a passkey. Until then,
      recovery codes and pairing codes keep you in.
    </Note>
  );
}

/** Names and creates a passkey for this device. */
export function PasskeyCreate({
  onCreated,
  submitLabel = 'Create passkey',
}: {
  onCreated?: (p: Passkey) => void;
  submitLabel?: string;
}) {
  const qc = useQueryClient();
  const support = usePasskeySupport();
  const [name, setName] = useState(() => defaultDeviceName());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (support.pending) return <Spinner label="Checking passkey support" />;
  if (!support.available && support.reason) return <PasskeyUnavailable reason={support.reason} />;

  const create = async (e: FormEvent) => {
    e.preventDefault();
    if (!name.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      const challenge = await call('passkeyRegisterOptions');
      let credential: Record<string, unknown>;
      try {
        credential = await createPasskey(challenge.options);
      } catch (err) {
        setError(webauthnErrorMessage(err, 'create'));
        return;
      }
      const registered = await call('passkeyRegisterVerify', {
        body: { challengeId: challenge.challengeId, name: name.trim(), credential },
      });
      // Registration rotated the session: its new token replaces the old one.
      setCsrfToken(registered.session.csrfToken);
      qc.setQueryData(qk.session, registered.session);
      await qc.invalidateQueries({ queryKey: qk.passkeys });
      onCreated?.(registered.passkey);
    } catch (err) {
      offerReauth(err);
      setError(
        isApiError(err, 'precondition_failed') || isApiError(err, 'unsupported')
          ? `${errorMessage(err)}`
          : `The passkey wasn’t saved. ${errorMessage(err)}`,
      );
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="passkey-create" onSubmit={(e) => void create(e)} method="post">
      <TextField
        label="Passkey name"
        hint="So you can tell your passkeys apart later."
        value={name}
        maxLength={64}
        required
        onChange={(e) => setName(e.target.value)}
      />
      <div className="passkey-create__actions">
        <Button
          type="submit"
          variant="primary"
          icon={busy ? undefined : <Fingerprint />}
          disabled={busy || !name.trim()}
        >
          {busy ? <Spinner size={12} /> : null}
          {busy ? 'Waiting for your device…' : submitLabel}
        </Button>
      </div>
      {error ? (
        <Banner tone="danger" role="alert">
          {error}
        </Banner>
      ) : null}
    </form>
  );
}

export function PasskeyRow({
  passkey,
  timezoneFormat,
  onRemove,
}: {
  passkey: Passkey;
  timezoneFormat: (iso: string) => string;
  onRemove: () => void;
}) {
  return (
    <li className="device">
      <span className="device__icon" aria-hidden="true">
        <KeyRound />
      </span>
      <span className="device__text">
        <span className="device__name">{passkey.name || 'Passkey'}</span>
        <span className="device__meta">
          Added {timezoneFormat(passkey.createdAt)}
          {passkey.lastUsedAt
            ? ` · last used ${timezoneFormat(passkey.lastUsedAt)}`
            : ' · not used yet'}
        </span>
      </span>
      <Button
        size="sm"
        variant="ghost"
        onClick={onRemove}
        aria-label={`Remove passkey ${passkey.name}`}
      >
        Remove…
      </Button>
    </li>
  );
}
