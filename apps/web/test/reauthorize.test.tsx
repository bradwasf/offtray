import type { Account } from '@offtray/contracts';
import { QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { setCsrfToken } from '../src/api/client';
import { createQueryClient } from '../src/api/queries';
import { setTransport } from '../src/api/transport';
import { type FakeControls, installFakeApi } from '../src/dev/fakeServer';
import { CommandsProvider } from '../src/features/commands/CommandsProvider';
import { ConfirmHost } from '../src/features/overlays/Confirm';
import { Reauthorize } from '../src/features/settings/Reauthorize';
import Settings from '../src/features/settings/Settings';
import { needsSignIn, sameMailbox } from '../src/features/settings/reauthorizeShared';
import { setUi } from '../src/state/app';
import { toastStore } from '../src/state/toasts';

let fake: FakeControls;

beforeEach(() => {
  fake = installFakeApi(setTransport);
  fake.setLatency(0, 0);
});

afterEach(() => {
  cleanup();
  setUi({ settings: null, reauthAccountId: null });
  toastStore.set([]);
  setCsrfToken(null);
  vi.restoreAllMocks();
});

function renderWithApp(node: ReactNode) {
  const qc = createQueryClient();
  return render(
    <QueryClientProvider client={qc}>
      <CommandsProvider>
        {node}
        <ConfirmHost />
      </CommandsProvider>
    </QueryClientProvider>,
  );
}

function account(id: string): Account {
  const a = fake.db.accounts.find((x) => x.id === id);
  if (!a) throw new Error('missing seed');
  return a;
}

/** Marks a seeded account as refused by its provider, as after a password change. */
function refuse(id: string): Account {
  const a = account(id);
  a.sync = {
    ...a.sync,
    phase: 'auth_required',
    errorCategory: 'auth',
    errorMessage: 'The provider refused the saved sign-in.',
    nextRetryAt: null,
  };
  return a;
}

const reauthCalls = () => fake.calls.filter((c) => c.route === 'reauthorizeAccount');

describe('re-authorisation helpers', () => {
  it('ask for a sign-in only when the provider refused one', () => {
    const a = account('acc_personal');
    expect(needsSignIn(a)).toBe(false);
    expect(needsSignIn({ ...a, sync: { ...a.sync, phase: 'auth_required' } })).toBe(true);
    expect(needsSignIn({ ...a, sync: { ...a.sync, phase: 'error', errorCategory: 'auth' } })).toBe(
      true,
    );
    expect(
      needsSignIn({ ...a, provider: 'mock', sync: { ...a.sync, phase: 'auth_required' } }),
    ).toBe(false);
  });

  it('compare mailboxes without case or surrounding space', () => {
    expect(sameMailbox(' Alex.Rivera@Example.com', 'alex.rivera@example.com ')).toBe(true);
    expect(sameMailbox('alex.rivera@example.com', 'sam.rivera@example.com')).toBe(false);
  });
});

describe('Settings › Accounts › Re-authorise (IMAP)', () => {
  it('is offered only on the account that needs it and keeps its data on a new password', async () => {
    refuse('acc_personal');
    const before = fake.db.convs.filter((c) => c.accountId === 'acc_personal').length;
    renderWithApp(<Settings section="accounts" />);

    expect(await screen.findByText(/needs a new sign-in before it can sync/)).toBeTruthy();
    expect(screen.getAllByRole('button', { name: /^Re-authorise / })).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: 'Re-authorise Personal' }));

    expect(await screen.findByRole('heading', { name: 'Re-authorise Personal' })).toBeTruthy();
    expect(screen.getByTestId('reauth-lead').textContent).toContain(
      account('acc_personal').emailAddress,
    );
    const password = screen.getByLabelText(/App password/);
    const submit = screen.getByRole('button', { name: 'Re-authorise' });
    expect((submit as HTMLButtonElement).disabled).toBe(true);

    // A refused password changes nothing and says why.
    fireEvent.change(password, { target: { value: 'synthetic-wrong-pass' } });
    fireEvent.click(submit);
    expect((await screen.findByRole('alert')).textContent).toMatch(/refused/);
    expect(account('acc_personal').sync.phase).toBe('auth_required');

    fireEvent.change(password, { target: { value: 'synthetic-renewed-pass' } });
    fireEvent.click(submit);
    expect(await screen.findByRole('heading', { name: 'Accounts' })).toBeTruthy();
    expect(reauthCalls().at(-1)?.body).toEqual({
      provider: 'imap-smtp',
      password: 'synthetic-renewed-pass',
    });
    expect(account('acc_personal').sync.errorCategory).toBeNull();
    expect(fake.db.convs.filter((c) => c.accountId === 'acc_personal')).toHaveLength(before);
    await waitFor(() =>
      expect(screen.queryByText(/needs a new sign-in before it can sync/)).toBeNull(),
    );
  });

  it('sends a changed SMTP user name only when asked to', async () => {
    const a = refuse('acc_side');
    renderWithApp(<Reauthorize account={a} onDone={() => undefined} onCancel={() => undefined} />);
    // No preset: a plain password, not an app password.
    const password = await screen.findByLabelText(/^Password/);
    fireEvent.change(password, { target: { value: 'synthetic-renewed-pass' } });
    fireEvent.click(screen.getByLabelText(/Change the user name for sending/));
    const submit = screen.getByRole('button', { name: 'Re-authorise' });
    expect((submit as HTMLButtonElement).disabled).toBe(true);
    fireEvent.change(screen.getByLabelText(/User name for sending/), {
      target: { value: 'outgoing@paperkite.test' },
    });
    fireEvent.click(submit);
    await waitFor(() => expect(reauthCalls()).toHaveLength(1));
    expect(reauthCalls()[0]?.body).toEqual({
      provider: 'imap-smtp',
      password: 'synthetic-renewed-pass',
      smtpUsername: 'outgoing@paperkite.test',
    });
  });

  it('asks for a recent sign-in and leaves the account as it was', async () => {
    const a = refuse('acc_personal');
    fake.db.signInStale = true;
    const done = vi.fn();
    renderWithApp(<Reauthorize account={a} onDone={done} onCancel={() => undefined} />);
    fireEvent.change(await screen.findByLabelText(/App password/), {
      target: { value: 'synthetic-renewed-pass' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Re-authorise' }));
    const dialog = await screen.findByRole('dialog', { name: 'Sign in again to continue' });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(done).not.toHaveBeenCalled();
    expect(account('acc_personal').sync.phase).toBe('auth_required');
  });
});

describe('Re-authorise (Gmail)', () => {
  async function signIn(email: string) {
    fake.auth.oauthEmail = email;
    fake.setOAuthOutcome('complete');
    fireEvent.change(await screen.findByLabelText(/Client ID/), {
      target: { value: '1234567890-synthetic.apps.example.com' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Open Google sign-in' }));
  }

  it('accepts only the account’s own mailbox', async () => {
    vi.spyOn(window, 'open').mockReturnValue(null);
    const a = refuse('acc_work');
    const done = vi.fn();
    renderWithApp(<Reauthorize account={a} onDone={done} onCancel={() => undefined} />);
    expect(await screen.findByRole('heading', { name: 'Re-authorise Work' })).toBeTruthy();

    await signIn('sam.rivera@example.com');
    const warning = await screen.findByRole('alert', {}, { timeout: 4000 });
    expect(warning.textContent).toMatch(/You signed in as sam\.rivera@example\.com/);
    expect(screen.queryByRole('button', { name: 'Re-authorise' })).toBeNull();
    expect(reauthCalls()).toHaveLength(0);

    fireEvent.click(screen.getByRole('button', { name: 'Start again' }));
    await signIn(a.emailAddress.toUpperCase());
    fireEvent.click(await screen.findByRole('button', { name: 'Re-authorise' }, { timeout: 4000 }));
    await waitFor(() => expect(done).toHaveBeenCalled());
    const body = reauthCalls()[0]?.body as { provider: string; authorizationId: string };
    expect(body.provider).toBe('gmail');
    expect(body.authorizationId).toMatch(/^oau_/);
    expect(account('acc_work').sync.errorCategory).toBeNull();
  }, 15_000);
});
