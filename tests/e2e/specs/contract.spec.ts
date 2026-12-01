/**
 * The real engine's output against the contract: every route below is
 * called on the real server in demo mode and its JSON response validated
 * with the route's Zod schema (the source the OpenAPI document is generated
 * from; see `support/api.ts`). The server's own Rust contract test does the
 * same against an engine double; this closes the gap to the real engine.
 */
import type { RouteName } from '@offtray/contracts';
import { validatedRoutes } from '../support/api';
import { detail, listAll } from '../support/data';
import { expect, test } from '../support/fixtures';

test('real-engine responses of every exercised route match the contract', async ({ owner }) => {
  test.slow();
  const api = owner.api;
  validatedRoutes.clear();
  await api.call('getMeta');
  await api.call('getSession');
  await api.call('getStatus');
  await api.call('getPreferences');
  await api.call('updatePreferences', { body: { density: 'compact' } });
  await api.call('getProviderCatalog');
  await api.call('listAccounts');
  const accountId = owner.accounts[0]?.id ?? '';
  await api.call('listMailboxes', { query: { accountId } });
  await api.call('getViewCounts');
  await api.call('getOAuthRedirect');
  await api.call('listDevices');
  await api.call('listPasskeys');
  await api.call('getRecoveryStatus');
  await api.call('getHostConfig');
  await api.call('createPairingCode');
  for (const view of [
    'inbox',
    'unread',
    'done',
    'sent',
    'drafts',
    'trash',
    'junk',
    'all',
    'snoozed',
    'pinned',
    'scheduled',
  ]) {
    await listAll(api, { view });
  }
  // Every conversation and every message body of the demo data.
  const all = await listAll(api, { view: 'all' });
  let attachments = 0;
  for (const c of all) {
    const d = await detail(api, c.id);
    for (const m of d.messages) {
      if (m.bodyState === 'ready' || m.bodyState === 'pending') {
        await api.call('getMessageBody', { params: { messageId: m.id } });
        await api.call('getMessageHeaders', { params: { messageId: m.id } });
      }
      for (const a of m.attachments.slice(0, 1)) {
        if (attachments++ < 5) {
          const r = await api.raw('getAttachment', {
            params: { messageId: m.id, attachmentId: a.id },
          });
          expect(r.status()).toBe(200);
        }
      }
    }
  }
  await api.call('search', { query: { q: 'is:unread' } });
  await api.call('suggestRecipients', { query: { q: 'no' } });
  const first = all[0];
  if (!first) throw new Error('no mail');
  const op = `op_contract_${Date.now()}`;
  await api.call('performAction', {
    body: { operationId: op, type: 'pin', conversationIds: [first.id] },
  });
  await api.call('undoAction', { params: { operationId: op } });
  const identity = owner.accounts[0]?.identities[0];
  if (!identity) throw new Error('no identity');
  const draft = await api.call('createDraft', {
    body: {
      accountId,
      kind: 'new',
      content: { identityId: identity.id, subject: 'Contract', bodyText: 'x' },
    },
  });
  await api.call('listDrafts');
  await api.call('getDraft', { params: { draftId: draft.id } });
  const updated = await api.call('updateDraft', {
    params: { draftId: draft.id },
    body: {
      expectedRevision: draft.revision,
      content: {
        identityId: identity.id,
        to: [{ name: null, address: 'friend@example.org' }],
        cc: [],
        bcc: [],
        subject: 'Contract',
        bodyText: 'y',
        bodyHtml: null,
      },
    },
  });
  const withFile = await api.call('addDraftAttachment', {
    params: { draftId: draft.id },
    data: Buffer.from('synthetic'),
    headers: { 'content-type': 'text/plain', 'x-filename': 'a.txt' },
  });
  const att = withFile.attachments[0];
  if (att)
    await api.call('removeDraftAttachment', {
      params: { draftId: draft.id, attachmentId: att.id },
    });
  const fresh = await api.call('getDraft', { params: { draftId: draft.id } });
  const sent = await api.call('sendDraft', {
    params: { draftId: draft.id },
    body: {
      idempotencyKey: `op_send_${Date.now()}`,
      expectedRevision: fresh.revision,
      sendAt: new Date(Date.now() + 86_400_000).toISOString(),
    },
  });
  await api.call('listOutbox');
  await api.call('cancelOutboxItem', { params: { outboxId: sent.id } });
  void updated;

  const expected: RouteName[] = [
    'getMeta',
    'getSession',
    'getStatus',
    'getPreferences',
    'updatePreferences',
    'getProviderCatalog',
    'listAccounts',
    'listMailboxes',
    'getViewCounts',
    'getOAuthRedirect',
    'listDevices',
    'listPasskeys',
    'getRecoveryStatus',
    'getHostConfig',
    'createPairingCode',
    'listConversations',
    'getConversation',
    'getMessageBody',
    'getMessageHeaders',
    'search',
    'suggestRecipients',
    'performAction',
    'undoAction',
    'createDraft',
    'listDrafts',
    'getDraft',
    'updateDraft',
    'addDraftAttachment',
    'removeDraftAttachment',
    'sendDraft',
    'listOutbox',
    'cancelOutboxItem',
  ];
  expect([...validatedRoutes].sort()).toEqual(expect.arrayContaining(expected));
});
