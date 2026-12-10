import type { Account, MessageSummary } from '@offtray/contracts';
import { QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { setCsrfToken } from '../src/api/client';
import { createQueryClient, qk } from '../src/api/queries';
import { setTransport } from '../src/api/transport';
import { type FakeControls, installFakeApi } from '../src/dev/fakeServer';
import { AiPanel } from '../src/features/ai/AiPanel';
import { CommandsProvider } from '../src/features/commands/CommandsProvider';
import { FoldersSettings } from '../src/features/folders/FoldersSettings';
import { Pickers } from '../src/features/overlays/Pickers';
import { routeTargets } from '../src/features/reader/MessageView';
import { setUi, uiStore } from '../src/state/app';
import { toastStore } from '../src/state/toasts';

let fake: FakeControls;

beforeEach(() => {
  fake = installFakeApi(setTransport);
  fake.setLatency(0, 0);
});

afterEach(() => {
  cleanup();
  setUi({ picker: null, folderEdit: null, routeRule: null });
  toastStore.set([]);
  setCsrfToken(null);
});

function renderWithApp(node: ReactNode) {
  const qc = createQueryClient();
  const utils = render(
    <QueryClientProvider client={qc}>
      <CommandsProvider>{node}</CommandsProvider>
    </QueryClientProvider>,
  );
  return { qc, ...utils };
}

const conversation = (subject: RegExp) => {
  const c = fake.db.convs.find((x) => subject.test(x.subject));
  if (!c) throw new Error('missing seed');
  return c;
};

const lastCall = (route: string) => fake.calls.filter((c) => c.route === route).at(-1);

describe('Settings › Folders', () => {
  it('says folders are Offtray-only and lists folders with their rules', async () => {
    renderWithApp(<FoldersSettings />);
    expect(
      await screen.findByText(/Other mail apps don’t see them, and nothing moves at your provider/),
    ).toBeTruthy();
    expect(await screen.findByDisplayValue('Travel')).toBeTruthy();
    expect(screen.getByDisplayValue('Receipts')).toBeTruthy();
    expect(screen.getByText('From trips@travel.example.net')).toBeTruthy();
    expect(screen.getByText('From anyone at shop.example.com')).toBeTruthy();
  });

  it('shows the server’s validation error and conflicts inline', async () => {
    renderWithApp(<FoldersSettings />);
    const form = await screen.findByRole('form', { name: 'Add a rule to Receipts' });
    fireEvent.change(within(form).getByLabelText('Kind'), { target: { value: 'domain' } });
    fireEvent.change(within(form).getByLabelText('Domain'), {
      target: { value: '@shop.example.org' },
    });
    fireEvent.click(within(form).getByRole('button', { name: 'Add rule' }));
    expect((await within(form).findByRole('alert')).textContent).toMatch(/without “@”/);

    fireEvent.change(within(form).getByLabelText('Kind'), { target: { value: 'sender' } });
    fireEvent.change(within(form).getByLabelText('Address'), {
      target: { value: 'Trips@travel.example.net' },
    });
    fireEvent.click(within(form).getByRole('button', { name: 'Add rule' }));
    await waitFor(() =>
      expect(within(form).getByRole('alert').textContent).toMatch(/already sends mail to “Travel”/),
    );
  });

  it('creates a folder, refusing a name that differs only by case', async () => {
    renderWithApp(<FoldersSettings />);
    const form = await screen.findByRole('form', { name: 'New folder' });
    const name = within(form).getByLabelText('Name');
    fireEvent.change(name, { target: { value: 'travel' } });
    fireEvent.click(within(form).getByRole('button', { name: 'Create folder' }));
    expect(await within(form).findByText('A folder with that name already exists.')).toBeTruthy();
    fireEvent.change(name, { target: { value: 'Clients' } });
    fireEvent.click(within(form).getByRole('switch', { name: 'Hide from Inbox' }));
    fireEvent.click(within(form).getByRole('button', { name: 'Create folder' }));
    expect(await screen.findByDisplayValue('Clients')).toBeTruthy();
    expect(fake.db.folders.find((f) => f.name === 'Clients')?.skipInbox).toBe(true);
  });
});

describe('Move to folder picker', () => {
  it('files the targets in the chosen folder', async () => {
    const c = conversation(/Interview loop/);
    setUi({ picker: { type: 'folder', ids: [c.id] } });
    renderWithApp(<Pickers />);
    const dialog = await screen.findByRole('dialog', { name: 'Move to folder' });
    fireEvent.click(await within(dialog).findByRole('option', { name: /Receipts/ }));
    await waitFor(() =>
      expect(lastCall('performAction')?.body).toMatchObject({
        type: 'set_folder',
        conversationIds: [c.id],
        folderId: 'fld_receipts',
      }),
    );
    expect(uiStore.get().picker).toBeNull();
    await waitFor(() => expect(toastStore.get().at(-1)?.message).toBe('Moved to Receipts'));
  });

  it('offers Remove from folder for a filed conversation, and New folder…', async () => {
    const c = conversation(/order has shipped/);
    setUi({ picker: { type: 'folder', ids: [c.id] } });
    const { qc } = renderWithApp(<Pickers />);
    qc.setQueryData(qk.conversation(c.id), fake.db.detail(c.id));
    const dialog = await screen.findByRole('dialog', { name: 'Move to folder' });
    // The folder it is in is marked, not offered again.
    expect((await within(dialog).findByRole('option', { name: /Receipts/ })).textContent).toMatch(
      /Current/,
    );
    fireEvent.click(within(dialog).getByRole('option', { name: 'Remove from folder' }));
    await waitFor(() =>
      expect(lastCall('performAction')?.body).toMatchObject({
        type: 'set_folder',
        folderId: null,
      }),
    );

    setUi({ picker: { type: 'folder', ids: [c.id] } });
    const again = await screen.findByRole('dialog', { name: 'Move to folder' });
    fireEvent.change(within(again).getByRole('combobox'), { target: { value: 'Bills' } });
    fireEvent.click(within(again).getByRole('option', { name: 'New folder “Bills”…' }));
    expect(uiStore.get().folderEdit).toEqual({ folderId: null, fileIds: [c.id], name: 'Bills' });
    const create = await screen.findByRole('dialog', { name: 'New folder' });
    expect(within(create).getByText(/only Offtray’s views change/)).toBeTruthy();
    fireEvent.click(within(create).getByRole('button', { name: 'Create and move' }));
    await waitFor(() => expect(fake.db.folders.some((f) => f.name === 'Bills')).toBe(true));
    const bills = fake.db.folders.find((f) => f.name === 'Bills');
    await waitFor(() =>
      expect(lastCall('performAction')?.body).toMatchObject({ folderId: bills?.id }),
    );
  });
});

describe('routing rules from the reader', () => {
  const message = (patch: Partial<MessageSummary>) =>
    ({
      accountId: 'acc_work',
      isDraft: false,
      from: { name: 'Maya Chen', address: 'Maya.Chen@Work.Example.org' },
      topic: null,
      ...patch,
    }) as MessageSummary;
  const account = {
    emailAddress: 'alex.rivera@work.example.org',
    identities: [{ address: 'alex.rivera@work.example.org' }],
  } as Account;

  it('offers sender, domain and topic, but nothing for the owner’s own mail', () => {
    const t = routeTargets(message({ topic: 'newsletter' }), account);
    expect(t.sender?.value).toBe('maya.chen@work.example.org');
    expect(t.domain?.value).toBe('work.example.org');
    expect(t.topic).toMatchObject({ kind: 'topic', value: 'newsletter' });
    expect(
      routeTargets(
        message({ from: { name: 'Me', address: 'Alex.Rivera@work.example.org' } }),
        account,
      ),
    ).toEqual({});
  });

  it('shows the real address beside the name and creates a sender rule', async () => {
    setUi({
      routeRule: {
        kind: 'sender',
        value: 'maya.chen@work.example.org',
        accountId: 'acc_work' as never,
        sender: {
          name: 'Receipts Team <spoof@example.org>',
          address: 'maya.chen@work.example.org',
        },
      },
    });
    renderWithApp(<Pickers />);
    const dialog = await screen.findByRole('dialog', { name: 'Always move mail from this sender' });
    expect(within(dialog).getByText('maya.chen@work.example.org')).toBeTruthy();
    expect(within(dialog).getByText('Receipts Team <spoof@example.org>')).toBeTruthy();
    const select = within(dialog).getByLabelText('Folder');
    await within(dialog).findByRole('option', { name: 'Receipts' });
    fireEvent.change(select, { target: { value: 'fld_receipts' } });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Create rule' }));
    await waitFor(() =>
      expect(lastCall('createFolderRule')?.body).toEqual({
        kind: 'sender',
        value: 'maya.chen@work.example.org',
        accountId: null,
        applyToExisting: true,
      }),
    );
    await waitFor(() => expect(uiStore.get().routeRule).toBeNull());
    expect(
      fake.db.folderRules.some(
        (r) => r.folderId === 'fld_receipts' && r.value === 'maya.chen@work.example.org',
      ),
    ).toBe(true);
    // applyToExisting filed Maya’s inbox mail of the work account: it leaves the Inbox.
    const filed = fake.db.convs.filter(
      (c) => c.folderId === 'fld_receipts' && c.messages.at(-1)?.from.address.startsWith('maya'),
    );
    expect(filed.length).toBeGreaterThan(0);
    expect(toastStore.get().at(-1)?.message).toMatch(/now goes to Receipts/);
  });
});

describe('local AI: suggest_folder', () => {
  const enableAi = () => {
    fake.ai.settings = { ...fake.ai.settings, enabled: true, model: 'synthetic-model:8b' };
    fake.ai.delayMs = 0;
  };

  it('is offered only when a folder exists', async () => {
    enableAi();
    fake.db.deleteFolder('fld_travel');
    fake.db.deleteFolder('fld_receipts');
    const c = conversation(/Interview loop/);
    renderWithApp(<AiPanel detail={fake.db.detail(c.id)} />);
    await screen.findByRole('button', { name: 'Summarize' });
    await waitFor(() => expect(fake.calls.some((x) => x.route === 'listFolders')).toBe(true));
    expect(screen.queryByRole('button', { name: 'Suggest folder' })).toBeNull();
  });

  it('shows a suggestion and applies it only on a click', async () => {
    enableAi();
    const c = conversation(/Your November statement/);
    renderWithApp(<AiPanel detail={fake.db.detail(c.id)} />);
    fireEvent.click(await screen.findByRole('button', { name: 'Suggest folder' }));
    const card = await screen.findByTestId('ai-result');
    expect(within(card).getByText('Suggested folder')).toBeTruthy();
    expect(card.textContent).toMatch(/Suggestion: Travel/);
    // Nothing was filed or routed by the model's answer.
    expect(fake.calls.some((x) => x.route === 'performAction')).toBe(false);
    expect(fake.calls.some((x) => x.route === 'createFolderRule')).toBe(false);

    fireEvent.click(within(card).getByRole('button', { name: 'Move here: Travel' }));
    await waitFor(() =>
      expect(lastCall('performAction')?.body).toMatchObject({
        type: 'set_folder',
        conversationIds: [c.id],
        folderId: 'fld_travel',
      }),
    );
    fireEvent.click(within(card).getByRole('button', { name: 'Always for this sender' }));
    await waitFor(() =>
      expect(lastCall('createFolderRule')?.body).toMatchObject({
        kind: 'sender',
        value: 'statements@bank.example.com',
      }),
    );
  });
});
