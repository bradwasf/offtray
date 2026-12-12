import type { Account, OAuthAuthorization, ReauthorizeAccountRequest } from '@offtray/contracts';
import { Banner, Button, Spinner } from '@offtray/ui';
import type { QueryClient } from '@tanstack/react-query';
import { Check } from 'lucide-react';
import { call } from '../../api/client';
import { qk } from '../../api/queries';
import { PRODUCT_NAME } from '../../app/identity';
import { showToast } from '../../state/toasts';

/** What re-authorising keeps, in the owner's words. */
export const KEPT_ON_REAUTH = 'messages, folders, pins, snoozes, drafts and settings';

/**
 * True when an account cannot sync until its owner signs in again: the
 * provider refused the saved credentials, or there are none (after a restore).
 * Demo accounts have no credentials to renew.
 */
export function needsSignIn(account: Account): boolean {
  if (account.provider === 'mock') return false;
  return account.sync.phase === 'auth_required' || account.sync.errorCategory === 'auth';
}

/** Mailbox addresses compare without case or surrounding space, as the server compares them. */
export function sameMailbox(a: string, b: string): boolean {
  return a.trim().toLowerCase() === b.trim().toLowerCase();
}

/**
 * Gives `account` new credentials in place. The server checks them with the
 * provider first, so on any error nothing has changed. Throws the API error.
 */
export async function reauthorize(
  qc: QueryClient,
  account: Account,
  body: ReauthorizeAccountRequest,
): Promise<void> {
  await call('reauthorizeAccount', { params: { accountId: account.id }, body });
  await qc.invalidateQueries({ queryKey: qk.accounts });
  showToast({ message: `${account.displayName} is signed in again. Sync is resuming.` });
}

/** The lead of an OAuth flow that renews an account instead of adding one. */
export function OAuthReauthLead({ account, provider }: { account: Account; provider: string }) {
  return (
    <p className="settings__lead" data-testid="reauth-lead">
      Sign in to {provider} as <strong>{account.emailAddress}</strong> again. {PRODUCT_NAME} keeps
      everything it holds for this account: {KEPT_ON_REAUTH}.
    </p>
  );
}

/**
 * The last step of an OAuth re-authorisation: confirm, or say plainly that
 * another mailbox was authorised and nothing changed.
 */
export function OAuthReauthResult({
  account,
  auth,
  provider,
  busy,
  onConfirm,
  onRestart,
}: {
  account: Account;
  auth: OAuthAuthorization;
  provider: string;
  busy: boolean;
  onConfirm: () => void;
  onRestart: () => void;
}) {
  const email = auth.emailAddress;
  if (email && !sameMailbox(email, account.emailAddress)) {
    return (
      <div className="oauth__result">
        <Banner tone="warning" role="alert">
          You signed in as <strong>{email}</strong>, but this account is{' '}
          <strong>{account.emailAddress}</strong>. Nothing was changed. Start again and sign in to{' '}
          {provider} as {account.emailAddress}.
        </Banner>
        <div className="dialog__actions">
          <Button variant="primary" onClick={onRestart}>
            Start again
          </Button>
        </div>
      </div>
    );
  }
  return (
    <div className="oauth__result">
      <Banner tone="success" icon={<Check />} role="status">
        Authorized <strong>{email ?? 'your mailbox'}</strong>.
      </Banner>
      <div className="dialog__actions">
        <Button variant="primary" onClick={onConfirm} disabled={busy}>
          {busy ? <Spinner size={12} /> : null}
          Re-authorise
        </Button>
      </div>
    </div>
  );
}
