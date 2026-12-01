import { Api } from '../support/api';
import { listAll } from '../support/data';
import { conversationList, expect, secondDevice, test } from '../support/fixtures';
import { collectListIds, rowById, sorted } from '../support/ui';

test('a change on one device appears on another through the event stream, without reload', async ({
  app,
  owner,
  context,
  server,
}) => {
  const other = await secondDevice(context, server);
  try {
    const { code } = await owner.api.call('createPairingCode');
    await other.api.enroll(code, 'Second browser');
    await other.page.goto(`${server.origin}/healthz`);
    await other.page.evaluate(
      (t) => localStorage.setItem('offtray.session.v1', t ?? ''),
      other.api.csrf,
    );
    await other.page.goto(server.origin);
    await expect(conversationList(other.page).getByRole('option').first()).toBeVisible();

    const [first] = await listAll(owner.api, { view: 'inbox' });
    if (!first) throw new Error('empty inbox');
    await expect(rowById(other.page, first.id)).toHaveCount(1);
    // Done on the first device...
    await rowById(app, first.id).click();
    await app
      .getByRole('toolbar', { name: 'Conversation actions' })
      .getByRole('button', { name: 'Done' })
      .click();
    // ...and the second device's inbox follows by itself.
    await expect(rowById(other.page, first.id)).toHaveCount(0, { timeout: 15_000 });
    // The event stream is authenticated with the session token, never the cookie alone.
    expect(other.net.offOrigin).toEqual([]);
  } finally {
    await other.context.close();
  }
});

test('search with structured filters matches the server', async ({ app, owner }) => {
  const sample = (await listAll(owner.api, { view: 'inbox' })).find(
    (c) => c.participants[0]?.address,
  );
  const from = sample?.participants[0]?.address ?? '';
  for (const q of [`from:${from}`, 'is:unread', 'has:attachment', 'harbor cutover']) {
    const server = await owner.api.call('search', { query: { q, limit: 100 } });
    if (q.startsWith('from:')) {
      expect(server.interpreted.filters.some((f) => f.key === 'from')).toBe(true);
      expect(server.items.length).toBeGreaterThan(0);
    }
    const box = app.getByRole('combobox', { name: 'Search mail' });
    if ((await box.count()) === 0)
      await app.getByRole('button', { name: 'Search', exact: true }).click();
    await box.fill(q);
    await box.press('Enter');
    await expect(app.getByLabel('Search understood as')).toBeVisible();
    const ui = await collectListIds(app);
    expect(sorted(ui), q).toEqual(sorted(server.items.map((c) => c.id)));
    await app.getByRole('button', { name: 'Close search' }).click();
  }
});

test('restart: state, drafts, snoozes and the session survive a SIGTERM restart', async ({
  app,
  owner,
  server,
}) => {
  const [a, b] = await listAll(owner.api, { view: 'inbox' });
  if (!a || !b) throw new Error('inbox too small');
  await owner.api.call('performAction', {
    body: { operationId: `op_r1_${Date.now()}`, type: 'done', conversationIds: [a.id] },
  });
  const until = new Date(Date.now() + 3 * 86_400_000).toISOString().replace(/\.\d+Z$/, '.000Z');
  await owner.api.call('performAction', {
    body: {
      operationId: `op_r2_${Date.now()}`,
      type: 'snooze',
      conversationIds: [b.id],
      snoozeUntil: until,
    },
  });
  await owner.api.call('performAction', {
    body: { operationId: `op_r3_${Date.now()}`, type: 'pin', conversationIds: [b.id] },
  });
  const account = owner.accounts[0];
  const identity = account?.identities[0];
  if (!account || !identity) throw new Error('no identity');
  const draft = await owner.api.call('createDraft', {
    body: {
      accountId: account.id,
      kind: 'new',
      content: { identityId: identity.id, subject: 'Survives a restart', bodyText: 'Kept.' },
    },
  });
  // Let the mutations reach the mock provider and its debounced snapshot.
  await expect
    .poll(async () =>
      (await owner.api.call('listAccounts')).items.every((x) => x.sync.pendingMutations === 0),
    )
    .toBe(true);
  await app.waitForTimeout(2_500);
  const before = sorted(
    await listAll(owner.api, { view: 'inbox' }).then((l) => l.map((c) => c.id)),
  );

  expect(await server.stop('SIGTERM')).toBe(0);
  await server.start();
  expect(server.setupCode).toBeNull();

  // The session cookie and token still work (sessions are stored; README).
  const s = await owner.api.refreshSession();
  expect(s.sessionId).toBeTruthy();
  await app.reload();
  await expect(conversationList(app).getByRole('option').first()).toBeVisible();
  const after = sorted(await listAll(owner.api, { view: 'inbox' }).then((l) => l.map((c) => c.id)));
  expect(after).toEqual(before);
  expect(after).not.toContain(a.id);
  const snoozed = (await owner.api.call('getConversation', { params: { conversationId: b.id } }))
    .conversation;
  expect(snoozed.snoozedUntil).toBe(until);
  expect(snoozed.pinned).toBe(true);
  expect((await owner.api.call('getDraft', { params: { draftId: draft.id } })).bodyText).toBe(
    'Kept.',
  );
  const done = await listAll(owner.api, { view: 'done' });
  expect(done.some((c) => c.id === a.id)).toBe(true);
  void Api;
});
