import { QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { setCsrfToken } from '../src/api/client';
import { createQueryClient } from '../src/api/queries';
import { setTransport } from '../src/api/transport';
import { type FakeControls, installFakeApi } from '../src/dev/fakeServer';
import { ConfirmHost } from '../src/features/overlays/Confirm';
import { AddAccount } from '../src/features/settings/AddAccount';
import { toastStore } from '../src/state/toasts';

let fake: FakeControls;

beforeEach(() => {
  fake = installFakeApi(setTransport);
  fake.setLatency(0, 0);
});

afterEach(() => {
  cleanup();
  toastStore.set([]);
  setCsrfToken(null);
});

const testCalls = () => fake.calls.filter((c) => c.route === 'testAccount');

async function fillCustomServer(allowPrivate: boolean) {
  render(
    <QueryClientProvider client={createQueryClient()}>
      <AddAccount onDone={() => undefined} />
      <ConfirmHost />
    </QueryClientProvider>,
  );
  fireEvent.click(await screen.findByRole('button', { name: /Other IMAP \/ SMTP server/ }));
  fireEvent.change(screen.getByLabelText('Email address'), {
    target: { value: 'sam@example.test' },
  });
  fireEvent.change(screen.getByLabelText('Username', { exact: true }), {
    target: { value: 'sam' },
  });
  fireEvent.change(screen.getByLabelText('Password'), { target: { value: 'synthetic-pass' } });
  fireEvent.change(screen.getByLabelText('IMAP host'), { target: { value: '192.0.2.10' } });
  fireEvent.change(screen.getByLabelText('SMTP host'), { target: { value: '192.0.2.10' } });
  if (allowPrivate) fireEvent.click(screen.getByLabelText(/Allow a server on this computer/));
}

describe('a mail server on the private network (security review I-4)', () => {
  it('asks for a recent sign-in when the session is not fresh', async () => {
    fake.db.signInStale = true;
    await fillCustomServer(true);
    fireEvent.click(screen.getByRole('button', { name: 'Test connection' }));
    const dialog = await screen.findByRole('dialog', { name: 'Sign in again to continue' });
    expect(within(dialog).getByRole('button', { name: 'Sign out and sign in again' })).toBeTruthy();
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    await waitFor(() =>
      expect(screen.queryByRole('dialog', { name: 'Sign in again to continue' })).toBeNull(),
    );
    expect(screen.getByText(/needs a recent sign-in/)).toBeTruthy();
    expect(testCalls()).toHaveLength(1);
    expect(screen.queryByRole('button', { name: 'Add account' })).toBeNull();
  });

  it('tests as before without the exception or with a recent sign-in', async () => {
    fake.db.signInStale = true;
    await fillCustomServer(false);
    fireEvent.click(screen.getByRole('button', { name: 'Test connection' }));
    expect(await screen.findByRole('button', { name: 'Add account' })).toBeTruthy();
    expect(screen.queryByRole('dialog', { name: 'Sign in again to continue' })).toBeNull();
    cleanup();

    fake.db.signInStale = false;
    await fillCustomServer(true);
    fireEvent.click(screen.getByRole('button', { name: 'Test connection' }));
    expect(await screen.findByRole('button', { name: 'Add account' })).toBeTruthy();
    expect(screen.queryByRole('dialog', { name: 'Sign in again to continue' })).toBeNull();
  });
});
