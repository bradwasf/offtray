/**
 * Generic IMAP + SMTP provider adapter.
 *
 * Connections: one primary IMAP connection used serially (sync, fetch,
 * mutations, drafts, Sent copies), one IDLE connection on INBOX, and a
 * short-lived SMTP connection per send. Every connection is validated by the
 * endpoint policy first and uses the TLS policy.
 */
import type { ImapFlow } from 'imapflow';
import {
  ProviderError,
  type AdapterContext,
  type MutationOutcome,
  type ProviderAdapter,
  type ProviderCapabilities,
  type ProviderIdentity,
  type ProviderMailbox,
  type ProviderMutation,
  type SaveDraftRequest,
  type SendOutcome,
  type SendRequest,
  type SyncBatch,
  type SyncRequest,
  type TlsInfo,
} from '@shm/contracts';
import { throwIfAborted } from './concurrency';
import {
  DEFAULT_TIMEOUTS,
  ImapSmtpConfig,
  type ImapSmtpCredentials,
  type ImapSmtpRuntimeOptions,
  type Timeouts,
} from './config';
import { resolveEndpoint, type EndpointPolicyOptions } from './endpoint-policy';
import { imapError, smtpError } from './errors';
import { IdleWatcher } from './idle';
import { ImapConnection, openImap, type OpenedImap } from './imap-client';
import { messageKey, parseMessageKey } from './keys';
import { findRole, listFolders, type MailboxInfo } from './mailboxes';
import { applyMutation, type MutationContext } from './mutations';
import { isPublicPreset, presetBehaviour } from './presets';
import { closeSmtp, openSmtp, smtpLogin, submit } from './smtp-client';
import { runSync } from './sync';
import { providerTlsOptions } from './tls-policy';

export const PRIMARY_IDENTITY_KEY = 'primary';

const IDLE_KEEPALIVE_MS = 25 * 60 * 1000;

export interface ImapSmtpAdapter extends ProviderAdapter {
  readonly kind: 'imap-smtp';
  waitForChanges(signal: AbortSignal): Promise<void>;
}

/** Capabilities before `connect`: nothing is promised. */
const UNKNOWN_CAPABILITIES: ProviderCapabilities = {
  mailboxModel: 'folders',
  nativeThreads: false,
  archive: false,
  trash: false,
  spam: false,
  move: false,
  copy: false,
  star: false,
  serverDrafts: false,
  serverSearch: false,
  push: false,
  automaticSentCopy: false,
  createMailbox: false,
  sendAs: false,
  incrementalSync: 'uid-poll',
};

/** Maps server capabilities and folder roles to ProviderCapabilities, honestly. */
export function mapCapabilities(
  caps: { has(name: string): boolean },
  mailboxes: MailboxInfo[],
  automaticSentCopy: boolean,
): ProviderCapabilities {
  const canMove = caps.has('MOVE') || caps.has('UIDPLUS');
  const role = (r: Parameters<typeof findRole>[1]): boolean => findRole(mailboxes, r) !== null;
  return {
    mailboxModel: 'folders',
    nativeThreads: false,
    archive: canMove && role('archive'),
    trash: canMove && role('trash'),
    spam: canMove && role('junk'),
    move: canMove,
    copy: true,
    star: true,
    // Replacing or deleting a draft needs UID EXPUNGE, or MOVE to a trash folder.
    serverDrafts: role('drafts') && (caps.has('UIDPLUS') || (caps.has('MOVE') && role('trash'))),
    serverSearch: false,
    push: caps.has('IDLE'),
    automaticSentCopy,
    createMailbox: false,
    sendAs: false,
    incrementalSync: caps.has('CONDSTORE') ? 'condstore' : 'uid-poll',
  };
}

function messageIdOf(raw: Uint8Array): string | null {
  const head = Buffer.from(
    raw.buffer,
    raw.byteOffset,
    Math.min(raw.byteLength, 64 * 1024),
  ).toString('latin1');
  const end = head.search(/\r?\n\r?\n/);
  const header = (end >= 0 ? head.slice(0, end) : head).replace(/\r?\n[ \t]+/g, ' ');
  const match = /^message-id:\s*(<[^<>\s]{1,996}>)/im.exec(header);
  return match?.[1] ?? null;
}

const ADDRESS = /^[^\s@<>()",;:\\[\]]{1,256}@[^\s@<>()",;:\\[\]]{1,255}$/;

export function createImapSmtpAdapter(
  context: AdapterContext<ImapSmtpConfig, ImapSmtpCredentials>,
  runtime: ImapSmtpRuntimeOptions = {},
): ImapSmtpAdapter {
  const parsedConfig = ImapSmtpConfig.safeParse(context.config);
  if (!parsedConfig.success) {
    throw new ProviderError('permanent', 'The account settings are invalid', {
      diagnostic: 'config:schema',
    });
  }
  const config = parsedConfig.data;
  const credentials = context.credentials;
  const logger = context.logger;
  const timeouts: Timeouts = { ...DEFAULT_TIMEOUTS, ...runtime.timeouts };
  const automaticSentCopy =
    runtime.automaticSentCopy ?? presetBehaviour(config.presetId).automaticSentCopy;
  const policy: EndpointPolicyOptions = {
    // Public presets never get the private-network exception.
    allowPrivateNetwork: config.allowPrivateNetwork && !isPublicPreset(config.presetId),
    ...(runtime.resolver ? { resolver: runtime.resolver } : {}),
    allowNonStandardPorts: runtime.allowNonStandardPorts === true,
  };

  const openImapConnection = async (
    signal: AbortSignal,
    maxIdleTimeMs?: number,
  ): Promise<OpenedImap> => {
    const endpoint = await resolveEndpoint(config.imap, 'imap', policy);
    const tlsOptions = providerTlsOptions({
      expectedName: endpoint.host,
      extraCaPem: config.extraCaPem,
    });
    return openImap(
      { endpoint, tlsOptions, credentials, timeouts, ...(maxIdleTimeMs ? { maxIdleTimeMs } : {}) },
      signal,
    );
  };

  const primary = new ImapConnection((signal) => openImapConnection(signal), timeouts);
  const idle = new IdleWatcher(
    (signal) => openImapConnection(signal, runtime.idleKeepaliveMs ?? IDLE_KEEPALIVE_MS),
    runtime.reconnectBackoffMs ?? { initial: 1_000, max: 60_000 },
  );

  let mailboxCache: MailboxInfo[] | null = null;
  let caps: ProviderCapabilities = UNKNOWN_CAPABILITIES;

  const remember = (client: ImapFlow, mailboxes: MailboxInfo[]): void => {
    mailboxCache = mailboxes;
    caps = mapCapabilities(client.capabilities, mailboxes, automaticSentCopy);
  };

  const refreshMailboxes = async (signal: AbortSignal): Promise<MailboxInfo[]> =>
    primary.read(signal, async (client) => {
      const mailboxes = await listFolders(client);
      remember(client, mailboxes);
      return mailboxes;
    });

  const mailboxes = async (signal: AbortSignal): Promise<MailboxInfo[]> =>
    mailboxCache ?? refreshMailboxes(signal);

  const mutationContext: MutationContext = { conn: primary, logger, mailboxes };

  const deleteDraft = async (key: string, signal: AbortSignal): Promise<void> => {
    let loc;
    try {
      loc = parseMessageKey(key);
    } catch {
      return; // unknown key: nothing to delete
    }
    const list = await mailboxes(signal);
    const drafts = findRole(list, 'drafts');
    const trash = findRole(list, 'trash');
    await primary.run(signal, async (client) => {
      let mailbox;
      try {
        mailbox = await client.mailboxOpen(loc.path, { readOnly: false });
      } catch (err) {
        if (imapError(err).category === 'not_found') {
          return;
        }
        throw err;
      }
      if (Number(mailbox.uidValidity) !== loc.uidValidity) {
        return;
      }
      const found = await client.fetchAll(
        String(loc.uid),
        { uid: true, flags: true },
        { uid: true },
      );
      const message = found.find((m) => m.uid === loc.uid);
      if (!message) {
        return;
      }
      const isDraft =
        (drafts !== null && drafts.path === loc.path) ||
        [...(message.flags ?? [])].some((f) => f.toLowerCase() === '\\draft');
      if (!isDraft) {
        throw new ProviderError('conflict', 'Refusing to delete a message that is not a draft', {
          diagnostic: 'draft:not-a-draft',
        });
      }
      if (client.capabilities.has('UIDPLUS')) {
        // \Deleted + UID EXPUNGE of exactly this UID.
        if (!(await client.messageDelete(String(loc.uid), { uid: true }))) {
          throw new ProviderError('transient', 'The draft could not be removed', {
            diagnostic: 'imap:expunge',
          });
        }
        return;
      }
      if (client.capabilities.has('MOVE') && trash && trash.path !== loc.path) {
        if (!(await client.messageMove(String(loc.uid), trash.path, { uid: true }))) {
          throw new ProviderError('transient', 'The draft could not be removed', {
            diagnostic: 'imap:move',
          });
        }
        return;
      }
      throw new ProviderError('unsupported', 'The server cannot remove a single message safely', {
        diagnostic: 'imap:no-uidplus',
      });
    });
  };

  const appendSentCopy = async (
    raw: Uint8Array,
    signal: AbortSignal,
  ): Promise<SendOutcome['sentCopy']> => {
    if (automaticSentCopy) {
      return 'provider';
    }
    try {
      const sent = findRole(await mailboxes(signal), 'sent');
      if (!sent) {
        logger.warn('smtp.sent_copy.no_folder', { account: context.accountAlias });
        return 'none';
      }
      const appended = await primary.run(signal, (client) =>
        client.append(sent.path, Buffer.from(raw), ['\\Seen']),
      );
      return appended ? 'appended' : 'none';
    } catch (err) {
      // The message was accepted: a failed copy never turns the send into a failure.
      logger.warn('smtp.sent_copy.failed', {
        account: context.accountAlias,
        category: err instanceof ProviderError ? err.category : 'unknown',
      });
      return 'none';
    }
  };

  const adapter: ImapSmtpAdapter = {
    kind: 'imap-smtp',

    capabilities: () => caps,

    async connect(signal) {
      const opened = await primary.connect(signal);
      if (!mailboxCache) {
        await refreshMailboxes(signal);
      }
      logger.info('imap.connected', {
        account: context.accountAlias,
        postQuantum: opened.tlsInfo?.postQuantum ?? false,
      });
    },

    async disconnect() {
      idle.close();
      await primary.close();
    },

    tlsInfo: (): TlsInfo | null => primary.tlsInfo,

    async listMailboxes(signal): Promise<ProviderMailbox[]> {
      return (await refreshMailboxes(signal)).map((m) => m.provider);
    },

    listIdentities(): Promise<ProviderIdentity[]> {
      return Promise.resolve([
        {
          key: PRIMARY_IDENTITY_KEY,
          name: config.displayName,
          address: config.emailAddress,
          isDefault: true,
          // IMAP/SMTP offers no way to confirm which From addresses the server allows.
          providerConfirmed: false,
        },
      ]);
    },

    async *sync(request: SyncRequest, signal: AbortSignal): AsyncGenerator<SyncBatch> {
      try {
        yield* runSync(
          {
            conn: primary,
            logger,
            flagPollLimit: runtime.flagPollLimit ?? 500,
            onMailboxes: (list) => {
              const client = primary.client;
              if (client) {
                remember(client, list);
              }
            },
          },
          request,
          signal,
        );
      } catch (err) {
        if (signal.aborted) {
          throw err;
        }
        throw imapError(err);
      }
    },

    async fetchRaw(key, signal) {
      const loc = parseMessageKey(key);
      const gone = (): ProviderError =>
        new ProviderError('not_found', 'The message no longer exists on the server', {
          diagnostic: 'imap:gone',
        });
      return primary.read(signal, async (client) => {
        let mailbox;
        try {
          // EXAMINE: even a careless fetch could not set \Seen.
          mailbox = await client.mailboxOpen(loc.path, { readOnly: true });
        } catch (err) {
          const mapped = imapError(err);
          throw mapped.category === 'not_found' ? gone() : mapped;
        }
        if (Number(mailbox.uidValidity) !== loc.uidValidity) {
          throw gone();
        }
        const message = await client.fetchOne(
          String(loc.uid),
          { uid: true, source: true },
          { uid: true },
        );
        if (!message || message.uid !== loc.uid || !message.source) {
          throw gone();
        }
        return new Uint8Array(message.source);
      });
    },

    async mutate(mutation: ProviderMutation, signal): Promise<MutationOutcome> {
      return applyMutation(mutationContext, mutation, signal);
    },

    async saveDraft(request: SaveDraftRequest, signal) {
      const drafts = findRole(await mailboxes(signal), 'drafts');
      if (!drafts) {
        throw new ProviderError('unsupported', 'This account has no drafts folder', {
          diagnostic: 'drafts:none',
        });
      }
      const raw = Buffer.from(request.raw);
      const key = await primary.run(signal, async (client) => {
        const result = await client.append(drafts.path, raw, ['\\Draft', '\\Seen']);
        if (!result) {
          throw new ProviderError('transient', 'The draft could not be saved', {
            diagnostic: 'imap:append',
          });
        }
        if (result.uid !== undefined && result.uidValidity !== undefined) {
          return messageKey(drafts.path, result.uidValidity, result.uid);
        }
        // No APPENDUID (no UIDPLUS): locate the draft by its Message-ID.
        const mailbox = await client.mailboxOpen(drafts.path, { readOnly: true });
        const messageId = messageIdOf(request.raw);
        if (result.uid !== undefined) {
          return messageKey(drafts.path, mailbox.uidValidity, result.uid);
        }
        const found = messageId
          ? await client.search({ header: { 'message-id': messageId } }, { uid: true })
          : [];
        const uid = Array.isArray(found) && found.length > 0 ? Math.max(...found) : null;
        if (uid === null) {
          throw new ProviderError('ambiguous', 'The draft was saved but could not be located', {
            diagnostic: 'drafts:unlocated',
          });
        }
        return messageKey(drafts.path, mailbox.uidValidity, uid);
      });
      if (request.replaceKey && request.replaceKey !== key) {
        try {
          await deleteDraft(request.replaceKey, signal);
        } catch (err) {
          logger.warn('imap.draft.replace_cleanup_failed', {
            account: context.accountAlias,
            category: err instanceof ProviderError ? err.category : 'unknown',
          });
        }
      }
      return { key };
    },

    deleteDraft,

    async send(request: SendRequest, signal): Promise<SendOutcome> {
      throwIfAborted(signal);
      const reject = (category: ProviderError['category'], message: string): SendOutcome => ({
        status: 'rejected',
        sentCopy: 'none',
        error: { category, message },
      });
      if (request.identityKey !== PRIMARY_IDENTITY_KEY) {
        return reject('permanent', 'This account cannot send as the selected identity');
      }
      if (request.envelope.from.toLowerCase() !== config.emailAddress.toLowerCase()) {
        return reject('permanent', 'The sender address does not belong to this account');
      }
      if (request.envelope.to.length === 0 || !request.envelope.to.every((a) => ADDRESS.test(a))) {
        return reject('permanent', 'The recipient list is invalid');
      }

      let session;
      try {
        const endpoint = await resolveEndpoint(config.smtp, 'smtp', policy);
        const tlsOptions = providerTlsOptions({
          expectedName: endpoint.host,
          extraCaPem: config.extraCaPem,
        });
        session = await openSmtp(endpoint, tlsOptions, timeouts, signal);
        await smtpLogin(session, credentials, signal);
      } catch (err) {
        if (signal.aborted) {
          throw err;
        }
        const error = smtpError(err);
        // Nothing was transmitted: definitely not sent.
        return reject(error.category, error.message);
      }

      // Exactly one submission attempt; no retries here.
      const result = await submit(session, request.envelope, request.raw, signal);
      closeSmtp(session);
      if (result.status === 'rejected') {
        return reject(result.category, result.error.message);
      }
      if (result.status === 'unknown') {
        logger.warn('smtp.send.unknown', { account: context.accountAlias });
        return {
          status: 'unknown',
          sentCopy: 'none',
          error: { category: 'ambiguous', message: result.error.message },
        };
      }
      if (result.rejectedRecipients > 0) {
        logger.warn('smtp.send.partial_rejection', {
          account: context.accountAlias,
          rejected: result.rejectedRecipients,
        });
      }
      const sentCopy = signal.aborted ? 'none' : await appendSentCopy(request.raw, signal);
      if (request.draftKey && !signal.aborted) {
        try {
          await deleteDraft(request.draftKey, signal);
        } catch (err) {
          logger.warn('imap.draft.cleanup_after_send_failed', {
            account: context.accountAlias,
            category: err instanceof ProviderError ? err.category : 'unknown',
          });
        }
      }
      return { status: 'accepted', sentCopy };
    },

    waitForChanges: (signal) => idle.wait(signal),
  };

  return adapter;
}
