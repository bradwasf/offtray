/* In-memory state and behaviour behind the fake API. Dev/test only. */
import {
  type Account,
  type AccountId,
  type ActionRequest,
  type ActionResult,
  type AttachmentMeta,
  type ConversationDetail,
  type ConversationId,
  type ConversationSummary,
  DEFAULT_PREFERENCES,
  type DeviceSession,
  type Draft,
  type DraftContent,
  type CreateDraftRequest,
  type CreateFolderRequest,
  type CreateFolderRuleRequest,
  type CreateFolderRuleResult,
  type EmailAddress,
  type Folder,
  type FolderId,
  type FolderRule,
  type FolderRuleId,
  MAX_FOLDER_RULES,
  MAX_FOLDERS,
  type Mailbox,
  type MailboxId,
  type MailboxRole,
  type MessageBody,
  type MessageId,
  type MessageSummary,
  type OutboxItem,
  type OutboxId,
  type Preferences,
  type SearchPage,
  type ServerEvent,
  Topic,
  type UpdateFolderRequest,
  type ViewCounts,
  type ViewId,
} from '@offtray/contracts';
import {
  type Location,
  messageIdOf,
  ME,
  type SeedConversation,
  type SeedFolder,
  seedAccounts,
  seedConversations,
  seedFolders,
  seedMailboxes,
} from './dataset';
import { HOSTILE_DOCUMENTS, HOSTILE_FRAGMENTS, HOSTILE_SUBJECT } from './hostile';

export type Scenario = 'default' | 'empty' | 'hostile' | 'large';

const esc = (s: string) =>
  s.replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c] ?? c,
  );
const iso = (ms: number) => new Date(ms).toISOString();
const acctKey = (id: string) => id.replace(/^acc_/, '');
const DAY = 86_400_000;

export class HttpError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly retryAfterSeconds?: number,
  ) {
    super(message);
  }
}

/** A `validation_failed` naming one field. */
export class FieldError extends Error {
  constructor(
    readonly path: string,
    message: string,
  ) {
    super(message);
  }
}

/** Existing conversations one `applyToExisting` files at most (ADR 0025). */
const APPLY_TO_EXISTING_LIMIT = 5000;
const ADDRESS = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const DOMAIN = /^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9-]{2,63}$/;

export class FakeDb {
  accounts: Account[] = [];
  /** App-only folders (ADR 0025); counts and rules are computed when listed. */
  folders: SeedFolder[] = [];
  folderRules: FolderRule[] = [];
  mailboxes: Mailbox[] = [];
  convs: SeedConversation[] = [];
  drafts = new Map<string, Draft>();
  /** Drafts hidden while their message sits in the outbox. */
  sendingDrafts = new Map<string, Draft>();
  outbox = new Map<string, OutboxItem>();
  prefs: Preferences;
  sessions: DeviceSession[];
  ops = new Map<string, ActionResult>();
  undo = new Map<string, SeedConversation[]>();
  signedOut = false;
  /**
   * This device's sign-in is not recent: like the real server, sensitive
   * account changes (re-authorising, testing or adding a server on the
   * private network) answer `403 forbidden`.
   */
  signInStale = false;
  scheduledAt = new Map<string, number>();
  private seq = 0;
  emit: (ev: ServerEvent) => void = () => undefined;

  constructor(
    readonly now: () => number,
    readonly scenario: Scenario,
    prefs: Partial<Preferences>,
  ) {
    const t = now();
    this.prefs = {
      ...DEFAULT_PREFERENCES,
      timezone: Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC',
      theme: 'dark',
      ...prefs,
    };
    this.sessions = [
      {
        id: 'ses_current' as DeviceSession['id'],
        deviceName: 'This Mac',
        kind: 'desktop',
        createdAt: iso(t - 30 * DAY),
        lastSeenAt: iso(t),
        expiresAt: iso(t + 30 * DAY),
        current: true,
      },
      {
        id: 'ses_tablet' as DeviceSession['id'],
        deviceName: 'Tablet (browser)',
        kind: 'browser',
        createdAt: iso(t - 12 * DAY),
        lastSeenAt: iso(t - 2 * DAY),
        expiresAt: iso(t + 18 * DAY),
        current: false,
      },
    ];
    if (scenario === 'empty') return;
    this.accounts = seedAccounts(t);
    this.mailboxes = seedMailboxes();
    if (scenario === 'hostile') {
      this.convs = [...HOSTILE_FRAGMENTS, ...HOSTILE_DOCUMENTS].map((v, i) => ({
        id: `cnv_hostile_${v.key}` as ConversationId,
        accountId: 'acc_personal' as AccountId,
        subject: i === 0 ? HOSTILE_SUBJECT : v.subject,
        location: 'inbox',
        labels: [],
        unread: true,
        starred: false,
        pinned: false,
        priority: 'normal',
        snoozedUntil: null,
        pending: false,
        failed: false,
        bodyKind: 'conversation',
        blockedImages: 0,
        rawHtml: v.html,
        messages: [
          {
            from: {
              name: '<b onmouseover="alert(1)">Mallory</b>',
              address: 'mallory@sentinel.test',
            },
            to: [ME],
            cc: [],
            at: t - (i + 1) * 60_000,
            text: '<img src=x onerror=alert(1)> snippet with markup',
            attachments: [],
          },
        ],
      }));
    } else {
      this.convs = seedConversations(t, { large: scenario === 'large' });
      const seeded = seedFolders(t);
      this.folders = seeded.folders;
      this.folderRules = seeded.rules;
    }
    this.sort();
  }

  private sort(): void {
    this.convs.sort((a, b) => this.lastAt(b) - this.lastAt(a));
  }

  private lastAt(c: SeedConversation): number {
    return c.messages[c.messages.length - 1]?.at ?? 0;
  }

  account(id: string): Account {
    const a = this.accounts.find((x) => x.id === id);
    if (!a) throw new HttpError(404, 'not_found', 'Account not found.');
    return a;
  }

  conv(id: string): SeedConversation {
    const c = this.convs.find((x) => x.id === id);
    if (!c) throw new HttpError(404, 'not_found', 'Conversation not found.');
    return c;
  }

  nextId(prefix: string): string {
    this.seq += 1;
    return `${prefix}_${this.now().toString(36)}${this.seq}`;
  }

  /* --------------------------------------------------------- projections */

  locationMailbox(accountId: string, loc: Location): MailboxId | null {
    const key = acctKey(accountId);
    const role: MailboxRole = loc === 'archive' ? 'archive' : loc;
    const mb =
      this.mailboxes.find((m) => m.accountId === accountId && m.role === role) ??
      (loc === 'archive'
        ? this.mailboxes.find((m) => m.accountId === accountId && m.role === 'all')
        : undefined);
    return mb?.id ?? (loc === 'archive' ? null : (`mb_${key}_${loc}` as MailboxId));
  }

  summary(c: SeedConversation): ConversationSummary {
    const seen = new Set<string>();
    const participants: EmailAddress[] = [];
    for (const m of c.messages) {
      if (seen.has(m.from.address)) {
        const i = participants.findIndex((p) => p.address === m.from.address);
        participants.push(...participants.splice(i, 1));
        continue;
      }
      seen.add(m.from.address);
      participants.push(m.from);
    }
    const last = c.messages[c.messages.length - 1];
    const locMb = this.locationMailbox(c.accountId, c.location);
    const roles: MailboxRole[] = [c.location === 'archive' ? 'archive' : c.location];
    if (c.starred) roles.push('starred');
    return {
      id: c.id,
      accountId: c.accountId,
      subject: c.subject,
      snippet: (last?.text ?? '').slice(0, 180),
      participants,
      lastMessageAt: iso(last?.at ?? 0),
      messageCount: c.messages.length,
      unreadCount: c.unread ? Math.min(2, c.messages.length) : 0,
      draftCount: c.location === 'drafts' ? 1 : 0,
      hasAttachments: c.messages.some((m) => m.attachments.length > 0),
      starred: c.starred,
      pinned: c.pinned,
      priority: c.priority,
      snoozedUntil: c.snoozedUntil ? iso(c.snoozedUntil) : null,
      folderId: c.folderId ?? null,
      roles,
      mailboxIds: [...(locMb ? [locMb] : []), ...c.labels],
      pending: c.pending,
      failed: c.failed,
    };
  }

  /** In a folder that hides its conversations from the Inbox, Unread and Priority views. */
  skipsInbox(c: SeedConversation): boolean {
    if (!c.folderId) return false;
    return this.folders.find((f) => f.id === c.folderId)?.skipInbox ?? false;
  }

  /** What a folder view lists: its conversations not snoozed and not only in trash or junk. */
  inFolder(c: SeedConversation, folderId: string): boolean {
    const snoozed = c.snoozedUntil !== null && c.snoozedUntil > this.now();
    return c.folderId === folderId && !snoozed && c.location !== 'junk' && c.location !== 'trash';
  }

  inView(c: SeedConversation, view: ViewId): boolean {
    const snoozed = c.snoozedUntil !== null && c.snoozedUntil > this.now();
    const live = c.location !== 'junk' && c.location !== 'trash';
    const hidden = this.skipsInbox(c);
    switch (view) {
      case 'inbox':
        return c.location === 'inbox' && !snoozed && !hidden;
      case 'unread':
        return c.unread && live && !snoozed && c.location !== 'sent' && !hidden;
      case 'priority':
        return c.priority === 'high' && c.location === 'inbox' && !snoozed && !hidden;
      case 'pinned':
        return c.pinned && live;
      case 'snoozed':
        return snoozed;
      case 'done':
        return c.location === 'archive';
      case 'drafts':
        return c.location === 'drafts';
      case 'scheduled':
        return this.scheduledAt.has(c.id);
      case 'sent':
        return c.location === 'sent';
      case 'junk':
        return c.location === 'junk';
      case 'trash':
        return c.location === 'trash';
      case 'all':
        return live;
    }
  }

  list(q: {
    view?: ViewId;
    mailboxId?: string;
    folderId?: string;
    accountId?: string;
    unread?: boolean;
    starred?: boolean;
    hasAttachment?: boolean;
    cursor?: string;
    limit: number;
  }): { items: ConversationSummary[]; nextCursor: string | null } {
    if (q.folderId && !this.folders.some((f) => f.id === q.folderId))
      throw new HttpError(404, 'not_found', 'Folder not found.');
    const rows = this.convs.filter((c) => {
      if (q.accountId && c.accountId !== q.accountId) return false;
      if (q.folderId) {
        if (!this.inFolder(c, q.folderId)) return false;
      } else if (q.mailboxId) {
        if (!this.summary(c).mailboxIds.includes(q.mailboxId as MailboxId)) return false;
      } else if (!this.inView(c, q.view ?? 'inbox')) return false;
      if (q.unread && !c.unread) return false;
      if (q.starred && !c.starred) return false;
      if (q.hasAttachment && !c.messages.some((m) => m.attachments.length)) return false;
      return true;
    });
    return this.page(rows, q.cursor, q.limit);
  }

  private page(rows: SeedConversation[], cursor: string | undefined, limit: number) {
    const offset = cursor ? Number.parseInt(cursor.slice(1), 10) || 0 : 0;
    const slice = rows.slice(offset, offset + limit);
    return {
      items: slice.map((c) => this.summary(c)),
      nextCursor: offset + limit < rows.length ? `o${offset + limit}` : null,
    };
  }

  counts(): ViewCounts {
    const views: ViewId[] = [
      'inbox',
      'unread',
      'priority',
      'pinned',
      'snoozed',
      'done',
      'drafts',
      'scheduled',
      'sent',
      'junk',
      'trash',
      'all',
    ];
    const unified: Partial<Record<ViewId, number>> = {};
    for (const v of views) {
      // The contract defines these as unread counts.
      unified[v] = this.convs.filter((c) => c.unread && this.inView(c, v)).length;
    }
    const accounts: Record<string, number> = {};
    for (const a of this.accounts) {
      accounts[a.id] = this.convs.filter(
        (c) => c.accountId === a.id && c.unread && this.inView(c, 'inbox'),
      ).length;
    }
    // Totals where a count of items reads better than an unread count.
    const totals: Partial<Record<ViewId, number>> = {};
    for (const v of ['drafts', 'snoozed', 'scheduled', 'pinned'] as const) {
      totals[v] = this.convs.filter((c) => this.inView(c, v)).length;
    }
    const folders: Record<string, number> = {};
    for (const f of this.folders) {
      folders[f.id] = this.convs.filter((c) => c.unread && this.inFolder(c, f.id)).length;
    }
    return { unified, accounts, totals, folders };
  }

  /* ------------------------------------------------------ app-only folders */

  folderList(): Folder[] {
    return [...this.folders]
      .sort((a, b) => a.position - b.position)
      .map((f) => {
        const rows = this.convs.filter((c) => this.inFolder(c, f.id));
        return {
          ...f,
          unreadCount: rows.filter((c) => c.unread).length,
          totalCount: rows.length,
          rules: this.folderRules.filter((r) => r.folderId === f.id),
        };
      });
  }

  folder(id: string): Folder {
    const f = this.folderList().find((x) => x.id === id);
    if (!f) throw new HttpError(404, 'not_found', 'Folder not found.');
    return f;
  }

  private nameTaken(name: string, except?: string): boolean {
    const n = name.trim().toLowerCase();
    return this.folders.some((f) => f.id !== except && f.name.toLowerCase() === n);
  }

  createFolder(req: CreateFolderRequest): Folder {
    if (this.folders.length >= MAX_FOLDERS)
      throw new HttpError(409, 'conflict', `You can have up to ${MAX_FOLDERS} folders.`);
    if (this.nameTaken(req.name))
      throw new HttpError(409, 'conflict', 'A folder with that name already exists.');
    const at = iso(this.now());
    const f: SeedFolder = {
      id: this.nextId('fld') as FolderId,
      name: req.name.trim(),
      colorIndex: req.colorIndex,
      skipInbox: req.skipInbox,
      position: this.folders.length,
      createdAt: at,
      updatedAt: at,
    };
    this.folders.push(f);
    return this.folder(f.id);
  }

  updateFolder(id: string, req: UpdateFolderRequest): Folder {
    const f = this.folders.find((x) => x.id === id);
    if (!f) throw new HttpError(404, 'not_found', 'Folder not found.');
    if (req.name !== undefined && this.nameTaken(req.name, id))
      throw new HttpError(409, 'conflict', 'A folder with that name already exists.');
    if (req.name !== undefined) f.name = req.name.trim();
    if (req.colorIndex !== undefined) f.colorIndex = req.colorIndex;
    if (req.skipInbox !== undefined) f.skipInbox = req.skipInbox;
    if (req.position !== undefined) {
      const order = [...this.folders].sort((a, b) => a.position - b.position);
      const rest = order.filter((x) => x.id !== id);
      rest.splice(Math.min(req.position, rest.length), 0, f);
      rest.forEach((x, i) => {
        x.position = i;
      });
    }
    f.updatedAt = iso(this.now());
    return this.folder(id);
  }

  /** Deletes the folder, its rules and its memberships; nothing changes at a provider. */
  deleteFolder(id: string): void {
    if (!this.folders.some((f) => f.id === id))
      throw new HttpError(404, 'not_found', 'Folder not found.');
    this.folders = this.folders.filter((f) => f.id !== id).sort((a, b) => a.position - b.position);
    this.folders.forEach((f, i) => {
      f.position = i;
    });
    this.folderRules = this.folderRules.filter((r) => r.folderId !== id);
    for (const c of this.convs) if (c.folderId === id) c.folderId = null;
  }

  createFolderRule(folderId: string, req: CreateFolderRuleRequest): CreateFolderRuleResult {
    const folder = this.folders.find((f) => f.id === folderId);
    if (!folder) throw new HttpError(404, 'not_found', 'Folder not found.');
    const value = req.value.trim().toLowerCase();
    if (req.kind === 'sender' && !ADDRESS.test(value))
      throw new FieldError('value', 'Enter a full email address, such as name@example.com.');
    if (req.kind === 'domain' && !DOMAIN.test(value))
      throw new FieldError('value', 'Enter a domain without “@”, such as example.com.');
    if (req.kind === 'topic' && !Topic.safeParse(value).success)
      throw new FieldError('value', 'Choose newsletter, notification or mailing list.');
    if (req.accountId !== null) this.account(req.accountId);
    const clash = this.folderRules.find(
      (r) => r.kind === req.kind && r.value === value && r.accountId === req.accountId,
    );
    if (clash) {
      const other = this.folders.find((f) => f.id === clash.folderId)?.name ?? 'another folder';
      throw new HttpError(409, 'conflict', `That rule already sends mail to “${other}”.`);
    }
    if (this.folderRules.length >= MAX_FOLDER_RULES)
      throw new HttpError(409, 'conflict', `You can have up to ${MAX_FOLDER_RULES} rules.`);
    const rule: FolderRule = {
      id: this.nextId('frl') as FolderRuleId,
      folderId: folder.id,
      kind: req.kind,
      value,
      accountId: req.accountId,
      createdAt: iso(this.now()),
    };
    this.folderRules.push(rule);
    let filed = 0;
    if (req.applyToExisting) {
      for (const c of this.convs) {
        if (filed >= APPLY_TO_EXISTING_LIMIT) break;
        if (!this.routable(c) || !this.ruleMatches(rule, c)) continue;
        c.folderId = folder.id;
        filed += 1;
      }
    }
    return { rule, filedConversations: filed };
  }

  deleteFolderRule(folderId: string, ruleId: string): void {
    const before = this.folderRules.length;
    this.folderRules = this.folderRules.filter(
      (r) => !(r.id === ruleId && r.folderId === folderId),
    );
    if (this.folderRules.length === before)
      throw new HttpError(404, 'not_found', 'Rule not found.');
  }

  /** Rules route only inbox mail in no folder that was not taken out of one by hand. */
  private routable(c: SeedConversation): boolean {
    return c.location === 'inbox' && !c.folderId && !c.folderOptOut;
  }

  /** The From address of the latest message, lowercased. */
  private senderOf(c: SeedConversation): string {
    return (c.messages.at(-1)?.from.address ?? '').toLowerCase();
  }

  private ruleMatches(r: FolderRule, c: SeedConversation): boolean {
    if (r.accountId !== null && r.accountId !== c.accountId) return false;
    const from = this.senderOf(c);
    const domain = from.slice(from.lastIndexOf('@') + 1);
    switch (r.kind) {
      case 'sender':
        return from === r.value;
      case 'domain':
        return domain === r.value || domain.endsWith(`.${r.value}`);
      case 'topic':
        return (c.topic ?? null) === r.value;
    }
  }

  /** The folder new mail goes to: sender, then the longest domain, then topic; account rules first. */
  routeFor(c: SeedConversation): FolderId | null {
    const kinds = { sender: 3, domain: 2, topic: 1 } as const;
    const best = this.folderRules
      .filter((r) => this.ruleMatches(r, c))
      .sort(
        (a, b) =>
          kinds[b.kind] - kinds[a.kind] ||
          (a.kind === 'domain' ? b.value.length - a.value.length : 0) ||
          (b.accountId ? 1 : 0) - (a.accountId ? 1 : 0),
      )[0];
    return best?.folderId ?? null;
  }

  /** Runs the rules over a conversation that just received inbox mail. */
  routeNewMail(c: SeedConversation): void {
    if (!this.routable(c)) return;
    c.folderId = this.routeFor(c);
  }

  /** Correspondents from local mail matching `q`, most frequent first. */
  suggestRecipients(q: string, accountId: string | undefined, limit: number): EmailAddress[] {
    const t = q.trim().toLowerCase();
    const seen = new Map<string, { a: EmailAddress; n: number }>();
    const own = new Set(
      this.accounts.flatMap((acc) => acc.identities.map((i) => i.address.toLowerCase())),
    );
    own.add(ME.address.toLowerCase());
    for (const c of this.convs) {
      if (accountId && c.accountId !== accountId) continue;
      for (const m of c.messages) {
        for (const a of [m.from, ...m.to, ...m.cc]) {
          const key = a.address.toLowerCase();
          if (own.has(key)) continue;
          const hit = key.includes(t) || (a.name ?? '').toLowerCase().includes(t);
          if (!hit) continue;
          const prev = seen.get(key);
          seen.set(key, { a: prev?.a.name ? prev.a : a, n: (prev?.n ?? 0) + 1 });
        }
      }
    }
    return [...seen.values()]
      .sort((x, y) => y.n - x.n || x.a.address.localeCompare(y.a.address))
      .slice(0, limit)
      .map((x) => x.a);
  }

  mailboxList(accountId?: string): Mailbox[] {
    return this.mailboxes
      .filter((m) => !accountId || m.accountId === accountId)
      .map((m) => {
        const inBox = this.convs.filter((c) => this.summary(c).mailboxIds.includes(m.id));
        return {
          ...m,
          totalCount: inBox.length,
          unreadCount: inBox.filter((c) => c.unread).length,
        };
      });
  }

  /* ------------------------------------------------------------- reading */

  messages(c: SeedConversation): MessageSummary[] {
    const locMb = this.locationMailbox(c.accountId, c.location);
    return c.messages.map((m, i) => {
      const id = messageIdOf(c.id, i);
      const attachments: AttachmentMeta[] = m.attachments.map((a, k) => ({
        id: `att_${c.id}_${i}_${k}` as AttachmentMeta['id'],
        messageId: id,
        filename: a.filename,
        mimeType: a.mimeType,
        sizeBytes: a.sizeBytes,
        inline: false,
        preview: a.mimeType.startsWith('image/')
          ? 'image'
          : a.mimeType === 'application/pdf'
            ? 'pdf'
            : 'none',
      }));
      return {
        id,
        accountId: c.accountId,
        conversationId: c.id,
        from: m.from,
        to: m.to,
        cc: m.cc,
        bcc: [],
        replyTo: [],
        deliveredTo: m.to[0]?.address ?? null,
        subject: i === 0 ? c.subject : `Re: ${c.subject}`,
        snippet: m.text.slice(0, 180),
        sentAt: iso(m.at - 4000),
        receivedAt: iso(m.at),
        unread: c.unread && i >= c.messages.length - 2,
        starred: c.starred && i === c.messages.length - 1,
        answered: false,
        isDraft: c.location === 'drafts',
        hasAttachments: attachments.length > 0,
        sizeBytes: 4200 + m.text.length * 2 + m.attachments.reduce((n, a) => n + a.sizeBytes, 0),
        mailboxIds: [...(locMb ? [locMb] : []), ...c.labels],
        attachments,
        bodyState: 'ready',
        topic: c.topic ?? null,
      };
    });
  }

  detail(id: string): ConversationDetail {
    const c = this.conv(id);
    return { conversation: this.summary(c), messages: this.messages(c) };
  }

  findMessage(messageId: string): { c: SeedConversation; index: number } {
    const m = /^(.*)_m(\d+)$/.exec(messageId);
    if (!m) throw new HttpError(404, 'not_found', 'Message not found.');
    const c = this.conv(m[1] ?? '');
    const index = Number(m[2]);
    if (!c.messages[index]) throw new HttpError(404, 'not_found', 'Message not found.');
    return { c, index };
  }

  body(messageId: MessageId, remoteImages: boolean): MessageBody {
    const { c, index } = this.findMessage(messageId);
    const msg = c.messages[index];
    if (!msg) throw new HttpError(404, 'not_found', 'Message not found.');
    const base = {
      messageId,
      truncated: false,
      remoteImagesLoaded: false,
      blockedRemoteImages: 0,
      notice: null,
    };
    if (this.tooExpensive)
      return { ...base, html: null, text: msg.text, notice: 'too_expensive' as const };
    if (c.rawHtml) return { ...base, html: c.rawHtml, text: null };
    const first = msg.from.name?.split(' ')[0] ?? msg.from.address;
    const quoteText = msg.quote ? `On an earlier date, someone wrote:\n${msg.quote}` : null;
    switch (c.bodyKind) {
      case 'plain':
        return {
          ...base,
          html: null,
          text: `${msg.text}\n\nhttps://photos.example.com/albums/ridge-walk\n\n${first}${quoteText ? `\n\n> ${quoteText.replace(/\n/g, '\n> ')}` : ''}`,
        };
      case 'newsletter':
        return {
          ...base,
          html: newsletterHtml(c.subject, msg.text, remoteImages),
          text: msg.text,
          blockedRemoteImages: remoteImages ? 0 : c.blockedImages,
          remoteImagesLoaded: remoteImages,
        };
      case 'notification':
        return {
          ...base,
          html: notificationHtml(c.subject, msg.text, msg.from.name ?? ''),
          text: msg.text,
        };
      case 'conversation':
        return {
          ...base,
          html: `<p>Hi Alex,</p><p>${esc(msg.text)}</p><p>Details are in the <a href="https://docs.example.com/shared/notes">shared notes</a>.</p><p>Best,<br>${esc(first)}</p>${
            quoteText
              ? `<blockquote data-offtray-quote="1"><p>${esc(quoteText).replace(/\n/g, '<br>')}</p></blockquote>`
              : ''
          }`,
          text: msg.text,
        };
    }
  }

  rawHeaders(messageId: MessageId): string {
    const { c, index } = this.findMessage(messageId);
    const m = c.messages[index];
    if (!m) throw new HttpError(404, 'not_found', 'Message not found.');
    const fmt = (a: EmailAddress) => (a.name ? `"${a.name}" <${a.address}>` : a.address);
    return [
      `Return-Path: <${m.from.address}>`,
      `Received: from mx.example.net (mx.example.net [192.0.2.10]) by mail.example.com with ESMTPS id 4Xyz; ${new Date(m.at).toUTCString()}`,
      `Authentication-Results: mail.example.com; spf=pass; dkim=pass header.d=${m.from.address.split('@')[1] ?? 'example.com'}; dmarc=pass`,
      `From: ${fmt(m.from)}`,
      `To: ${m.to.map(fmt).join(', ')}`,
      ...(m.cc.length ? [`Cc: ${m.cc.map(fmt).join(', ')}`] : []),
      `Subject: ${index === 0 ? c.subject : `Re: ${c.subject}`}`,
      `Date: ${new Date(m.at).toUTCString()}`,
      `Message-ID: <${c.id}.${index}@example.com>`,
      'MIME-Version: 1.0',
      'Content-Type: multipart/alternative; boundary="b1"',
    ].join('\r\n');
  }

  /* ------------------------------------------------------------- actions */

  perform(req: ActionRequest): ActionResult {
    const prior = this.ops.get(req.operationId);
    if (prior) return prior;
    if (
      req.type === 'set_folder' &&
      req.folderId &&
      !this.folders.some((f) => f.id === req.folderId)
    )
      throw new HttpError(404, 'not_found', 'Folder not found.');
    const failures: ActionResult['failures'] = [];
    const affected: ConversationId[] = [];
    const snapshot: SeedConversation[] = [];
    for (const id of req.conversationIds) {
      const c = this.convs.find((x) => x.id === id);
      if (!c) {
        failures.push({ id, category: 'not_found', message: 'Conversation not found.' });
        continue;
      }
      const caps = this.account(c.accountId).capabilities;
      if (req.type === 'done' && !caps.archive) {
        failures.push({ id, category: 'unsupported', message: 'This account has no archive.' });
        continue;
      }
      snapshot.push(structuredClone(c));
      this.apply(c, req);
      affected.push(id);
    }
    const result: ActionResult = {
      operationId: req.operationId,
      status:
        failures.length === 0 ? 'applied' : affected.length === 0 ? 'failed' : 'partially_failed',
      affectedConversationIds: affected,
      undoable: affected.length > 0 && !['mark_read', 'mark_unread'].includes(req.type),
      failures,
    };
    this.ops.set(req.operationId, result);
    this.undo.set(req.operationId, snapshot);
    this.sort();
    return result;
  }

  private apply(c: SeedConversation, req: ActionRequest): void {
    const to = (l: Location) => {
      c.location = l;
    };
    switch (req.type) {
      case 'done':
        return to('archive');
      case 'restore':
      case 'not_spam':
        return to('inbox');
      case 'trash':
        return to('trash');
      case 'spam':
        return to('junk');
      case 'mark_read':
        c.unread = false;
        return;
      case 'mark_unread':
        c.unread = true;
        return;
      case 'star':
        c.starred = true;
        return;
      case 'unstar':
        c.starred = false;
        return;
      case 'pin':
        c.pinned = true;
        return;
      case 'unpin':
        c.pinned = false;
        return;
      case 'snooze':
        c.snoozedUntil = req.snoozeUntil ? Date.parse(req.snoozeUntil) : null;
        return;
      case 'unsnooze':
        c.snoozedUntil = null;
        return;
      case 'set_priority':
        c.priority = req.priority ?? c.priority;
        return;
      case 'move': {
        const target = this.mailboxes.find((m) => m.id === req.mailboxId);
        if (!target) return;
        const roleLoc: Partial<Record<MailboxRole, Location>> = {
          inbox: 'inbox',
          archive: 'archive',
          all: 'archive',
          trash: 'trash',
          junk: 'junk',
          sent: 'sent',
          drafts: 'drafts',
        };
        const loc = target.role ? roleLoc[target.role] : undefined;
        if (loc) return to(loc);
        if (c.location === 'inbox') c.location = 'archive';
        if (!c.labels.includes(target.id)) c.labels = [...c.labels, target.id];
        return;
      }
      case 'add_label':
        if (req.mailboxId && !c.labels.includes(req.mailboxId))
          c.labels = [...c.labels, req.mailboxId];
        return;
      case 'remove_label':
        c.labels = c.labels.filter((l) => l !== req.mailboxId);
        return;
      case 'set_folder':
        // Taking a conversation out by hand is an opt-out; filing it replaces one (ADR 0025).
        if (req.folderId) {
          c.folderId = req.folderId;
          c.folderOptOut = false;
        } else if (c.folderId) {
          c.folderId = null;
          c.folderOptOut = true;
        }
        return;
    }
  }

  undoOp(operationId: string): ActionResult {
    const snap = this.undo.get(operationId);
    const original = this.ops.get(operationId);
    if (!snap || !original) throw new HttpError(404, 'not_found', 'Nothing to undo.');
    for (const s of snap) {
      const i = this.convs.findIndex((c) => c.id === s.id);
      if (i >= 0) this.convs[i] = s;
    }
    this.undo.delete(operationId);
    this.sort();
    return { ...original, status: 'applied', undoable: false, failures: [] };
  }

  /* -------------------------------------------------------------- drafts */

  createDraft(req: CreateDraftRequest): Draft {
    const account = this.account(req.accountId);
    const identity = account.identities.find((i) => i.isDefault) ?? account.identities[0];
    if (!identity)
      throw new HttpError(422, 'validation_failed', 'The account has no sending identity.');
    let to: EmailAddress[] = [];
    let cc: EmailAddress[] = [];
    let subject = '';
    let bodyText = '';
    let conversationId: ConversationId | null = null;
    let attachments: Draft['attachments'] = [];
    if (req.inReplyToMessageId) {
      const { c, index } = this.findMessage(req.inReplyToMessageId);
      if (c.accountId !== req.accountId)
        throw new HttpError(422, 'validation_failed', 'Source message belongs to another account.');
      const m = c.messages[index];
      if (m) {
        conversationId = c.id;
        const strip = c.subject.replace(/^((re|fwd?|aw|sv):\s*)+/i, '');
        const quoted = `\n\nOn ${new Date(m.at).toUTCString()}, ${m.from.name ?? m.from.address} wrote:\n> ${m.text.replace(/\n/g, '\n> ')}`;
        if (req.kind === 'forward') {
          subject = `Fwd: ${strip}`;
          bodyText = `\n\n---------- Forwarded message ----------\nFrom: ${m.from.name ?? ''} <${m.from.address}>\nSubject: ${c.subject}\n\n${m.text}`;
          attachments = m.attachments.map((a, k) => ({
            id: `att_fwd_${c.id}_${k}` as Draft['attachments'][number]['id'],
            ...a,
          }));
        } else {
          subject = `Re: ${strip}`;
          bodyText = quoted;
          to = [m.from];
          if (req.kind === 'reply_all') {
            const mine = new Set(account.identities.map((i) => i.address));
            cc = [...m.to, ...m.cc].filter(
              (a) => !mine.has(a.address) && a.address !== m.from.address,
            );
          }
        }
      }
    }
    if (identity.signatureText && req.kind === 'new')
      bodyText = `\n\n-- \n${identity.signatureText}`;
    const content: DraftContent = {
      identityId: identity.id,
      to,
      cc,
      bcc: [],
      subject,
      bodyText,
      bodyHtml: null,
      ...(req.content ?? {}),
    };
    const draft: Draft = {
      ...content,
      id: this.nextId('drf') as Draft['id'],
      accountId: req.accountId,
      kind: req.kind,
      inReplyToMessageId: req.inReplyToMessageId ?? null,
      conversationId,
      revision: 1,
      attachments,
      updatedAt: iso(this.now()),
      syncState: 'local',
      syncConflict: false,
    };
    // Like the server: a draft created with text is pushed to the provider.
    if (req.content && account.capabilities.serverDrafts) draft.syncState = 'syncing';
    this.drafts.set(draft.id, draft);
    if (draft.syncState === 'syncing') this.settleProviderSave(draft.id, draft.revision);
    return draft;
  }

  draft(id: string): Draft {
    const d = this.drafts.get(id);
    if (!d) throw new HttpError(404, 'not_found', 'Draft not found.');
    return d;
  }

  updateDraft(id: string, expectedRevision: number, content: DraftContent): Draft {
    const d = this.draft(id);
    if (d.revision !== expectedRevision) {
      throw new HttpError(409, 'conflict', 'This draft was changed elsewhere.');
    }
    const serverDrafts = this.account(d.accountId).capabilities.serverDrafts;
    const next: Draft = {
      ...d,
      ...content,
      revision: d.revision + 1,
      updatedAt: iso(this.now()),
      syncState: serverDrafts ? 'syncing' : 'local',
      syncConflict: false,
    };
    this.drafts.set(id, next);
    if (serverDrafts) this.settleProviderSave(id, next.revision);
    return next;
  }

  /** How the simulated provider answers draft saves (ADR 0023). */
  providerDrafts: 'ok' | 'failing' = 'ok';
  /** Delay of the simulated provider save. */
  providerSaveMs = 250;

  /** Like the server's debounced push: settles the save, then emits a drafts event. */
  private settleProviderSave(id: string, revision: number): void {
    setTimeout(() => {
      const d = this.drafts.get(id);
      if (!d || d.revision !== revision) return;
      this.drafts.set(id, {
        ...d,
        syncState: this.providerDrafts === 'ok' ? 'synced' : 'error',
      });
      this.emitDrafts(d.accountId);
    }, this.providerSaveMs);
  }

  private emitDrafts(accountId: string): void {
    this.emit({
      type: 'changed',
      scope: 'drafts',
      accountId: accountId as Draft['accountId'],
      conversationIds: null,
    });
  }

  /** Simulates the provider recovering: a failing draft is saved on the next retry. */
  recoverProviderDrafts(): void {
    this.providerDrafts = 'ok';
    for (const d of this.drafts.values())
      if (d.syncState === 'error') this.settleProviderSave(d.id, d.revision);
  }

  /**
   * Simulates an edit in another mail app that met unsaved local edits: the
   * server keeps both versions and flags the local one (ADR 0023).
   */
  providerConflict(id: string): Draft {
    const d = this.draft(id);
    const copy: Draft = {
      ...d,
      id: this.nextId('drf') as Draft['id'],
      subject: `${d.subject} (from the provider)`,
      revision: 1,
      attachments: [],
      updatedAt: iso(this.now()),
      syncState: 'synced',
      syncConflict: true,
    };
    this.drafts.set(copy.id, copy);
    const next: Draft = { ...d, syncState: 'local', syncConflict: true };
    this.drafts.set(id, next);
    this.emitDrafts(d.accountId);
    return next;
  }

  /** Simulates the draft being deleted in another mail app. */
  deleteDraftElsewhere(id: string): void {
    const d = this.draft(id);
    this.drafts.delete(id);
    this.emitDrafts(d.accountId);
  }

  /** Simulates an edit on another device. */
  touchDraft(id: string): Draft {
    const d = this.draft(id);
    const next: Draft = {
      ...d,
      subject: `${d.subject} (edited on Tablet)`,
      bodyText: `${d.bodyText}\n\nAdded on another device.`,
      revision: d.revision + 1,
      updatedAt: iso(this.now()),
    };
    this.drafts.set(id, next);
    return next;
  }

  addAttachment(id: string, filename: string, mimeType: string, size: number): Draft {
    const d = this.draft(id);
    const next: Draft = {
      ...d,
      attachments: [
        ...d.attachments,
        {
          id: this.nextId('att') as Draft['attachments'][number]['id'],
          filename: filename
            .replace(/[/\\]/g, '_')
            .replace(/\p{Cc}/gu, '_')
            .slice(0, 255),
          mimeType,
          sizeBytes: size,
        },
      ],
      revision: d.revision + 1,
      updatedAt: iso(this.now()),
    };
    this.drafts.set(id, next);
    return next;
  }

  removeAttachment(id: string, attachmentId: string): Draft {
    const d = this.draft(id);
    const next: Draft = {
      ...d,
      attachments: d.attachments.filter((a) => a.id !== attachmentId),
      revision: d.revision + 1,
      updatedAt: iso(this.now()),
    };
    this.drafts.set(id, next);
    return next;
  }

  send(id: string, expectedRevision: number, sendAt: string | null): OutboxItem {
    const d = this.draft(id);
    if (d.revision !== expectedRevision)
      throw new HttpError(409, 'conflict', 'This draft was changed elsewhere.');
    if (d.to.length + d.cc.length + d.bcc.length === 0) {
      throw new HttpError(422, 'validation_failed', 'Add at least one recipient.');
    }
    const t = this.now();
    const due = sendAt ? Date.parse(sendAt) : t + this.prefs.undoSendSeconds * 1000;
    const item: OutboxItem = {
      id: this.nextId('out') as OutboxId,
      accountId: d.accountId,
      draftId: d.id,
      status: sendAt ? 'scheduled' : 'undo_window',
      subject: d.subject,
      recipientCount: d.to.length + d.cc.length + d.bcc.length,
      sendAt: iso(due),
      createdAt: iso(t),
      updatedAt: iso(t),
      errorCategory: null,
      errorMessage: null,
      actions: [],
    };
    this.outbox.set(item.id, item);
    this.drafts.delete(d.id);
    this.sendingDrafts.set(d.id, d);
    if (this.holdNext) {
      const kind = this.holdNext;
      this.holdNext = null;
      const waiting: OutboxItem =
        kind === 'unknown'
          ? {
              ...item,
              status: 'unknown',
              errorCategory: 'ambiguous',
              errorMessage: 'The connection closed after the message was handed over.',
              actions: ['mark_sent', 'restore_draft'],
            }
          : {
              ...item,
              status: 'failed',
              errorCategory: 'permanent',
              errorMessage: 'The scheduled time passed while the server was offline.',
              actions: ['send_now', 'restore_draft'],
            };
      this.outbox.set(item.id, waiting);
      return waiting;
    }
    if (!sendAt) {
      setTimeout(() => this.deliver(item.id), Math.max(0, due - this.now()));
    }
    return item;
  }

  private deliver(outboxId: string): void {
    const item = this.outbox.get(outboxId);
    if (!item || item.status !== 'undo_window') return;
    const draft = item.draftId ? this.sendingDrafts.get(item.draftId) : undefined;
    const sent: OutboxItem = { ...item, status: 'sent', updatedAt: iso(this.now()) };
    this.outbox.set(outboxId, sent);
    if (draft) {
      const identity = this.account(draft.accountId).identities.find(
        (i) => i.id === draft.identityId,
      );
      const from = { name: identity?.name ?? null, address: identity?.address ?? ME.address };
      const msg = {
        from,
        to: draft.to,
        cc: draft.cc,
        at: this.now(),
        text: draft.bodyText,
        attachments: draft.attachments,
      };
      const existing = draft.conversationId
        ? this.convs.find((c) => c.id === draft.conversationId)
        : undefined;
      if (existing) existing.messages.push(msg);
      else
        this.convs.push({
          id: this.nextId('cnv') as ConversationId,
          accountId: draft.accountId,
          subject: draft.subject || '(no subject)',
          location: 'sent',
          labels: [],
          unread: false,
          starred: false,
          pinned: false,
          priority: 'normal',
          snoozedUntil: null,
          pending: false,
          failed: false,
          bodyKind: 'plain',
          blockedImages: 0,
          messages: [msg],
        });
      this.sendingDrafts.delete(draft.id);
      this.sort();
    }
    this.emit({ type: 'outbox', item: sent });
    this.emit({
      type: 'changed',
      scope: 'conversations',
      accountId: item.accountId,
      conversationIds: null,
    });
  }

  /** Every body answers the "too expensive to process" fallback (tests). */
  tooExpensive = false;

  /** Puts the next sent draft into a state that waits for the owner (tests). */
  holdNext: 'unknown' | 'held' | null = null;

  /** The owner's decision about an item that waits for one (like the server). */
  resolve(outboxId: string, action: OutboxItem['actions'][number]): OutboxItem {
    const item = this.outbox.get(outboxId);
    if (!item) throw new HttpError(404, 'not_found', 'Not in the outbox.');
    if (!item.actions.includes(action))
      throw new HttpError(409, 'conflict', 'This message does not wait for that decision.');
    const t = iso(this.now());
    if (action === 'send_now') {
      const next: OutboxItem = {
        ...item,
        status: 'undo_window',
        sendAt: t,
        updatedAt: t,
        actions: [],
        errorCategory: null,
        errorMessage: null,
      };
      this.outbox.set(outboxId, next);
      setTimeout(() => this.deliver(outboxId), 0);
      return next;
    }
    const done: OutboxItem = {
      ...item,
      status: action === 'mark_sent' ? 'sent' : 'cancelled',
      updatedAt: t,
      actions: [],
    };
    this.outbox.set(outboxId, done);
    const draft = item.draftId ? this.sendingDrafts.get(item.draftId) : undefined;
    if (draft) {
      this.sendingDrafts.delete(draft.id);
      if (action === 'restore_draft')
        this.drafts.set(draft.id, { ...draft, revision: draft.revision + 1, updatedAt: t });
    }
    return done;
  }

  cancel(outboxId: string): OutboxItem {
    const item = this.outbox.get(outboxId);
    if (!item) throw new HttpError(404, 'not_found', 'Not in the outbox.');
    if (item.status !== 'undo_window' && item.status !== 'scheduled') {
      throw new HttpError(409, 'conflict', 'This message has already been handed to the provider.');
    }
    const cancelled: OutboxItem = { ...item, status: 'cancelled', updatedAt: iso(this.now()) };
    this.outbox.set(outboxId, cancelled);
    const draft = item.draftId ? this.sendingDrafts.get(item.draftId) : undefined;
    if (draft) {
      this.drafts.set(draft.id, {
        ...draft,
        revision: draft.revision + 1,
        updatedAt: iso(this.now()),
      });
      this.sendingDrafts.delete(draft.id);
    }
    return cancelled;
  }

  /* -------------------------------------------------------------- search */

  search(
    q: string,
    accountId: string | undefined,
    cursor: string | undefined,
    limit: number,
  ): SearchPage {
    const filters: { key: string; value: string }[] = [];
    const warnings: string[] = [];
    const words: string[] = [];
    const re = /(\w+):("[^"]*"|\S+)|("[^"]*"|\S+)/g;
    const KNOWN = new Set(['from', 'to', 'subject', 'has', 'is', 'in', 'after', 'before']);
    for (const m of q.matchAll(re)) {
      if (m[1]) {
        const key = m[1].toLowerCase();
        const value = (m[2] ?? '').replace(/^"|"$/g, '');
        if (KNOWN.has(key)) filters.push({ key, value });
        else warnings.push(`Ignored unknown filter “${key}:”`);
      } else if (m[3]) words.push(m[3].replace(/^"|"$/g, '').toLowerCase());
    }
    const rows = this.convs.filter((c) => {
      if (accountId && c.accountId !== accountId) return false;
      const s = this.summary(c);
      const hay = [
        c.subject,
        ...c.messages.map((m) => `${m.text} ${m.from.name ?? ''} ${m.from.address}`),
      ]
        .join(' ')
        .toLowerCase();
      for (const f of filters) {
        const v = f.value.toLowerCase();
        if (
          f.key === 'from' &&
          !c.messages.some((m) =>
            `${m.from.name ?? ''} ${m.from.address}`.toLowerCase().includes(v),
          )
        )
          return false;
        if (
          f.key === 'to' &&
          !c.messages.some((m) =>
            m.to.some((a) => `${a.name ?? ''} ${a.address}`.toLowerCase().includes(v)),
          )
        )
          return false;
        if (f.key === 'subject' && !c.subject.toLowerCase().includes(v)) return false;
        if (f.key === 'has' && v.startsWith('attach') && !s.hasAttachments) return false;
        if (f.key === 'is' && v === 'unread' && !c.unread) return false;
        if (f.key === 'is' && v === 'starred' && !c.starred) return false;
        if (f.key === 'is' && v === 'pinned' && !c.pinned) return false;
        if (f.key === 'in' && !this.inView(c, (v === 'archive' ? 'done' : v) as ViewId))
          return false;
        if (f.key === 'after' && Date.parse(s.lastMessageAt) < Date.parse(f.value)) return false;
        if (f.key === 'before' && Date.parse(s.lastMessageAt) >= Date.parse(f.value)) return false;
      }
      return words.every((w) => hay.includes(w));
    });
    const page = this.page(rows, cursor, limit);
    return {
      ...page,
      interpreted: { text: words.join(' '), filters, warnings },
      coverage: { complete: false, oldestIndexedAt: iso(this.now() - 400 * DAY) },
    };
  }
}

/* ------------------------------------------------------------- body HTML */

function newsletterHtml(subject: string, text: string, remote: boolean): string {
  const img = (path: string, h: number) =>
    remote
      ? `<img src="https://images.fieldnotes.example.com/${path}" alt="" width="560" height="${h}" style="display:block;width:100%;height:auto;border-radius:6px">`
      : '';
  return `<table role="presentation" width="100%" cellpadding="0" cellspacing="0" style="background:#f4f1ea;padding:24px 0"><tr><td align="center">
<table role="presentation" width="600" cellpadding="0" cellspacing="0" style="max-width:600px;background:#fffdf8;border:1px solid #e6e0d2;border-radius:8px;font-family:Georgia,serif;color:#2b2a26">
<tr><td style="padding:28px 32px 8px"><div style="font:600 12px/1 -apple-system,Helvetica,sans-serif;letter-spacing:.12em;text-transform:uppercase;color:#8a6d3b">Field Notes Weekly · Issue 142</div>
<h1 style="font-size:28px;line-height:1.2;margin:14px 0 8px;color:#1d1c1a">${esc(subject.replace(/^Issue \d+: /, ''))}</h1>
<p style="font-size:16px;line-height:1.6;color:#4a4740">${esc(text)}</p></td></tr>
<tr><td style="padding:8px 32px">${img('hero.jpg', 280)}</td></tr>
<tr><td style="padding:8px 32px 0"><h2 style="font-size:19px;margin:16px 0 6px;color:#1d1c1a">The tools that disappear</h2>
<p style="font-size:16px;line-height:1.6;color:#4a4740">The best tools stop asking for attention. A good pen, a quiet editor, a well-kept list. This week we talked to three readers about the instruments they no longer notice.</p>
<p><a href="https://fieldnotes.example.com/issues/142/tools" style="display:inline-block;background:#2b2a26;color:#fffdf8;padding:10px 16px;border-radius:4px;text-decoration:none;font:600 14px -apple-system,Helvetica,sans-serif">Read the essay</a></p></td></tr>
<tr><td style="padding:8px 32px">${img('coast.jpg', 200)}${img('map.jpg', 160)}</td></tr>
<tr><td style="padding:8px 32px 24px"><h2 style="font-size:19px;margin:16px 0 6px;color:#1d1c1a">A reader’s map of quiet coastal paths</h2>
<p style="font-size:16px;line-height:1.6;color:#4a4740">Seven routes, none longer than a morning, all chosen for the sound of the water rather than the view.</p>${img('notebook.jpg', 140)}</td></tr>
<tr><td style="padding:16px 32px 28px;border-top:1px solid #e6e0d2;font:13px/1.5 -apple-system,Helvetica,sans-serif;color:#77726a">You are receiving this because you subscribed at fieldnotes.example.com. <a href="https://fieldnotes.example.com/unsubscribe" style="color:#8a6d3b">Unsubscribe</a></td></tr>
</table></td></tr></table>`;
}

function notificationHtml(subject: string, text: string, from: string): string {
  return `<div style="font-family:-apple-system,Helvetica,Arial,sans-serif;color:#1f2328;background:#ffffff;padding:20px">
<div style="border:1px solid #d0d7de;border-radius:6px;overflow:hidden;max-width:560px">
<div style="background:#f6f8fa;border-bottom:1px solid #d0d7de;padding:12px 16px;font-weight:600;font-size:14px">${esc(from)}</div>
<div style="padding:16px"><p style="margin:0 0 8px;font-size:16px;font-weight:600">${esc(subject)}</p>
<p style="margin:0 0 16px;font-size:14px;line-height:1.5;color:#424a53">${esc(text)}</p>
<a href="https://app.example.net/details" style="display:inline-block;padding:6px 12px;border-radius:6px;background:#1f6feb;color:#ffffff;text-decoration:none;font-size:14px">View details</a></div></div>
<p style="font-size:12px;color:#57606a;margin-top:12px">This is an automated message from a fabricated service.</p></div>`;
}
