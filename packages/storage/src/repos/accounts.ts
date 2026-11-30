import type {
  Account,
  AccountId,
  Identity,
  IdentityId,
  ProviderCapabilities,
  ProviderIdentity,
  ProviderKind,
} from '@shm/contracts';
import type { Ctx } from '../context';
import { NotFoundError, StorageValidationError } from '../errors';
import { newId, parseJson, toBool, toInt, toIso } from '../util';
import type { BlobsRepo } from './blobs';
import type { SyncRepo } from './sync';

export interface NewAccount {
  provider: ProviderKind;
  presetId: string | null;
  displayName: string;
  emailAddress: string;
  colorIndex?: number;
  /** Non-secret provider configuration (hosts, ports, options). Secrets go to the secret store. */
  config?: Record<string, unknown>;
  capabilities: ProviderCapabilities;
}

export interface AccountRecord {
  id: AccountId;
  provider: ProviderKind;
  presetId: string | null;
  displayName: string;
  emailAddress: string;
  colorIndex: number;
  config: Record<string, unknown>;
  capabilities: ProviderCapabilities;
  paused: boolean;
  createdAt: number;
  updatedAt: number;
}

interface Row {
  id: string;
  provider: ProviderKind;
  preset_id: string | null;
  display_name: string;
  email_address: string;
  color_index: number;
  config_json: string;
  capabilities_json: string;
  paused: number;
  created_at: number;
  updated_at: number;
}

const toRecord = (r: Row): AccountRecord => ({
  id: r.id as AccountId,
  provider: r.provider,
  presetId: r.preset_id,
  displayName: r.display_name,
  emailAddress: r.email_address,
  colorIndex: r.color_index,
  config: parseJson<Record<string, unknown>>(r.config_json, {}),
  capabilities: parseJson<ProviderCapabilities>(r.capabilities_json, {} as ProviderCapabilities),
  paused: toBool(r.paused),
  createdAt: r.created_at,
  updatedAt: r.updated_at,
});

const SECRET_LIKE = /pass(word|phrase)?|secret|token|credential|private.?key|api.?key/i;

/** Refuse config objects that look like they carry credentials. Secrets belong in the secret store. */
function assertNoSecrets(value: unknown, depth = 0): void {
  if (depth > 8 || value === null || typeof value !== 'object') return;
  for (const [k, v] of Object.entries(value)) {
    if (SECRET_LIKE.test(k)) {
      throw new StorageValidationError('account config must not contain credentials');
    }
    assertNoSecrets(v, depth + 1);
  }
}

export class AccountsRepo {
  readonly #ctx: Ctx;
  readonly #sync: SyncRepo;
  readonly #blobs: BlobsRepo;

  constructor(ctx: Ctx, sync: SyncRepo, blobs: BlobsRepo) {
    this.#ctx = ctx;
    this.#sync = sync;
    this.#blobs = blobs;
  }

  create(input: NewAccount): AccountRecord {
    const config = input.config ?? {};
    assertNoSecrets(config);
    const color = input.colorIndex ?? 0;
    if (!Number.isInteger(color) || color < 0 || color > 7) {
      throw new StorageValidationError('colorIndex must be 0-7');
    }
    return this.#ctx.tx(() => {
      const id = newId<AccountId>();
      const now = this.#ctx.now();
      this.#ctx.run(
        `INSERT INTO accounts (id, provider, preset_id, display_name, email_address, color_index,
           config_json, capabilities_json, paused, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)`,
        id,
        input.provider,
        input.presetId,
        input.displayName,
        input.emailAddress,
        color,
        JSON.stringify(config),
        JSON.stringify(input.capabilities),
        now,
        now,
      );
      this.#ctx.run('INSERT INTO sync_cursors (account_id, updated_at) VALUES (?, ?)', id, now);
      return this.#require(id);
    });
  }

  #require(id: AccountId): AccountRecord {
    const r = this.get(id);
    if (!r) throw new NotFoundError('account');
    return r;
  }

  get(id: AccountId): AccountRecord | null {
    const r = this.#ctx.get<Row>('SELECT * FROM accounts WHERE id = ?', id);
    return r ? toRecord(r) : null;
  }

  list(): AccountRecord[] {
    return this.#ctx.all<Row>('SELECT * FROM accounts ORDER BY created_at, id').map(toRecord);
  }

  update(
    id: AccountId,
    patch: {
      displayName?: string;
      colorIndex?: number;
      paused?: boolean;
      config?: Record<string, unknown>;
      capabilities?: ProviderCapabilities;
    },
  ): AccountRecord {
    if (patch.config) assertNoSecrets(patch.config);
    if (
      patch.colorIndex !== undefined &&
      (!Number.isInteger(patch.colorIndex) || patch.colorIndex < 0 || patch.colorIndex > 7)
    ) {
      throw new StorageValidationError('colorIndex must be 0-7');
    }
    return this.#ctx.tx(() => {
      const cur = this.#require(id);
      this.#ctx.run(
        `UPDATE accounts SET display_name = ?, color_index = ?, paused = ?, config_json = ?,
           capabilities_json = ?, updated_at = ? WHERE id = ?`,
        patch.displayName ?? cur.displayName,
        patch.colorIndex ?? cur.colorIndex,
        toInt(patch.paused ?? cur.paused),
        JSON.stringify(patch.config ?? cur.config),
        JSON.stringify(patch.capabilities ?? cur.capabilities),
        this.#ctx.now(),
        id,
      );
      return this.#require(id);
    });
  }

  /**
   * Remove the account and purge ALL of its local data: messages, bodies,
   * attachments, FTS rows, blobs, conversations, mailboxes, identities,
   * drafts, outbox jobs, mutations, snoozes and cursors. Never touches the
   * provider. Afterwards the FTS index is optimized so purged terms are
   * physically removed from its segments. Returns false if it did not exist.
   */
  delete(id: AccountId): boolean {
    return this.#ctx.tx(() => {
      if (!this.get(id)) return false;
      this.#ctx.run(
        'DELETE FROM messages_fts WHERE rowid IN (SELECT pk FROM messages WHERE account_id = ?)',
        id,
      );
      this.#blobs.deleteForAccount(id);
      // Conversation-scoped metadata references conversations, not accounts; it cascades from them.
      this.#ctx.run('DELETE FROM accounts WHERE id = ?', id);
      this.#ctx.run(`INSERT INTO messages_fts (messages_fts) VALUES ('optimize')`);
      return true;
    });
  }

  /* ------------------------------------------------------------ identities */

  /** Replace the identities of an account with the provider's list (matched by provider key). */
  setIdentities(accountId: AccountId, list: readonly ProviderIdentity[]): Identity[] {
    return this.#ctx.tx(() => {
      this.#require(accountId);
      const keys = list.map((i) => i.key);
      this.#ctx.run(
        `DELETE FROM identities WHERE account_id = ?
         AND provider_key NOT IN (SELECT value FROM json_each(?))`,
        accountId,
        JSON.stringify(keys),
      );
      for (const i of list) {
        this.#ctx.run(
          `INSERT INTO identities (id, account_id, provider_key, name, address, is_default, provider_confirmed)
           VALUES (?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT (account_id, provider_key) DO UPDATE SET name = excluded.name,
             address = excluded.address, is_default = excluded.is_default,
             provider_confirmed = excluded.provider_confirmed`,
          newId<IdentityId>(),
          accountId,
          i.key,
          i.name,
          i.address,
          toInt(i.isDefault),
          toInt(i.providerConfirmed),
        );
      }
      return this.identities(accountId);
    });
  }

  setSignature(identityId: IdentityId, signatureText: string | null): void {
    const r = this.#ctx.run(
      'UPDATE identities SET signature_text = ? WHERE id = ?',
      signatureText,
      identityId,
    );
    if (r.changes === 0) throw new NotFoundError('identity');
  }

  identities(accountId: AccountId): Identity[] {
    return this.#ctx
      .all<{
        id: string;
        account_id: string;
        name: string;
        address: string;
        is_default: number;
        provider_confirmed: number;
        signature_text: string | null;
      }>(
        `SELECT id, account_id, name, address, is_default, provider_confirmed, signature_text
         FROM identities WHERE account_id = ? ORDER BY is_default DESC, address, id`,
        accountId,
      )
      .map((r) => ({
        id: r.id as IdentityId,
        accountId: r.account_id as AccountId,
        name: r.name,
        address: r.address,
        isDefault: toBool(r.is_default),
        providerConfirmed: toBool(r.provider_confirmed),
        signatureText: r.signature_text,
      }));
  }

  /** Identity's provider key, scoped to its account. */
  identityKey(accountId: AccountId, identityId: IdentityId): string | null {
    return (
      this.#ctx.get<{ k: string }>(
        'SELECT provider_key AS k FROM identities WHERE id = ? AND account_id = ?',
        identityId,
        accountId,
      )?.k ?? null
    );
  }

  /** The contracts `Account` view, with identities and sync state. */
  toAccount(id: AccountId): Account | null {
    const r = this.get(id);
    if (!r) return null;
    return {
      id: r.id,
      provider: r.provider,
      presetId: r.presetId,
      displayName: r.displayName,
      emailAddress: r.emailAddress,
      colorIndex: r.colorIndex,
      capabilities: r.capabilities,
      identities: this.identities(id),
      sync: this.#sync.getState(id),
      createdAt: toIso(r.createdAt),
    };
  }
}
