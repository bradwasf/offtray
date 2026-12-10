/**
 * Fabricated dataset for the dev/test fake API. Every name, address and
 * message here is synthetic; addresses use reserved domains only
 * (example.com/.org/.net, *.example, *.test).
 */
import type {
  Account,
  AccountId,
  ConversationId,
  EmailAddress,
  Folder,
  FolderId,
  FolderRule,
  FolderRuleId,
  Mailbox,
  MailboxId,
  MailboxRole,
  MessageId,
  Priority,
  ProviderCapabilities,
  SyncState,
  Topic,
} from '@offtray/contracts';

export type Location = 'inbox' | 'archive' | 'sent' | 'drafts' | 'junk' | 'trash';
export type BodyKind = 'conversation' | 'newsletter' | 'plain' | 'notification';

export interface SeedMessage {
  from: EmailAddress;
  to: EmailAddress[];
  cc: EmailAddress[];
  at: number;
  text: string;
  quote?: string;
  attachments: { filename: string; mimeType: string; sizeBytes: number }[];
}

export interface SeedConversation {
  id: ConversationId;
  accountId: AccountId;
  subject: string;
  location: Location;
  labels: MailboxId[];
  unread: boolean;
  starred: boolean;
  pinned: boolean;
  priority: Priority;
  snoozedUntil: number | null;
  pending: boolean;
  failed: boolean;
  bodyKind: BodyKind;
  blockedImages: number;
  messages: SeedMessage[];
  /** Detected from headers when stored (ADR 0025); the fake keeps one per conversation. */
  topic?: Topic | null;
  /** App-only folder membership. */
  folderId?: FolderId | null;
  /** Taken out of a folder by hand: rules leave it alone. */
  folderOptOut?: boolean;
  /** Custom HTML body (hostile corpus). */
  rawHtml?: string;
}

/* ------------------------------------------------------------------ helpers */

const id = <T extends string>(s: string) => s as T;

function rng(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

/* ----------------------------------------------------------------- accounts */

const baseCaps: ProviderCapabilities = {
  mailboxModel: 'folders',
  nativeThreads: false,
  archive: true,
  trash: true,
  spam: true,
  move: true,
  copy: true,
  star: true,
  serverDrafts: true,
  serverSearch: false,
  push: true,
  automaticSentCopy: false,
  createMailbox: true,
  sendAs: false,
  incrementalSync: 'condstore',
};

function sync(now: number, patch: Partial<SyncState> = {}): SyncState {
  return {
    phase: 'idle',
    lastSuccessAt: new Date(now - 2 * MIN).toISOString(),
    lastAttemptAt: new Date(now - 2 * MIN).toISOString(),
    nextRetryAt: null,
    errorCategory: null,
    errorMessage: null,
    pendingMutations: 0,
    failedMutations: 0,
    progress: null,
    coverage: {
      oldestSyncedAt: new Date(now - 400 * DAY).toISOString(),
      complete: true,
      messageCount: 4120,
    },
    tls: {
      protocol: 'TLSv1.3',
      cipher: 'TLS_AES_256_GCM_SHA384',
      keyExchangeGroup: 'X25519MLKEM768',
      postQuantum: true,
    },
    ...patch,
  };
}

export const ME: EmailAddress = { name: 'Alex Rivera', address: 'alex@example.com' };
export const ME_WORK: EmailAddress = {
  name: 'Alex Rivera',
  address: 'alex.rivera@work.example.org',
};
export const ME_SIDE: EmailAddress = { name: 'Alex Rivera', address: 'hello@paperkite.test' };

export function seedAccounts(now: number): Account[] {
  const created = new Date(now - 200 * DAY).toISOString();
  return [
    {
      id: id('acc_personal'),
      provider: 'imap-smtp',
      presetId: 'example-mail',
      displayName: 'Personal',
      emailAddress: ME.address,
      colorIndex: 0,
      capabilities: baseCaps,
      identities: [
        {
          id: id('idn_personal'),
          accountId: id('acc_personal'),
          name: 'Alex Rivera',
          address: ME.address,
          isDefault: true,
          providerConfirmed: true,
          signatureText: 'Alex',
        },
      ],
      sync: sync(now),
      createdAt: created,
    },
    {
      id: id('acc_work'),
      provider: 'gmail',
      presetId: null,
      displayName: 'Work',
      emailAddress: ME_WORK.address,
      colorIndex: 1,
      capabilities: {
        ...baseCaps,
        mailboxModel: 'labels',
        nativeThreads: true,
        serverSearch: true,
        automaticSentCopy: true,
        sendAs: true,
        incrementalSync: 'history',
      },
      identities: [
        {
          id: id('idn_work'),
          accountId: id('acc_work'),
          name: 'Alex Rivera',
          address: ME_WORK.address,
          isDefault: true,
          providerConfirmed: true,
          signatureText: 'Alex Rivera\nProduct, Work Example',
        },
        {
          id: id('idn_work_team'),
          accountId: id('acc_work'),
          name: 'Design Team',
          address: 'design-team@work.example.org',
          isDefault: false,
          providerConfirmed: true,
          signatureText: null,
        },
      ],
      sync: sync(now, {
        tls: {
          protocol: 'TLSv1.3',
          cipher: 'TLS_AES_128_GCM_SHA256',
          keyExchangeGroup: 'X25519',
          postQuantum: false,
        },
      }),
      createdAt: created,
    },
    {
      id: id('acc_side'),
      provider: 'imap-smtp',
      presetId: null,
      displayName: 'Paper Kite',
      emailAddress: ME_SIDE.address,
      colorIndex: 4,
      capabilities: {
        ...baseCaps,
        archive: false,
        createMailbox: false,
        incrementalSync: 'uid-poll',
        push: false,
      },
      identities: [
        {
          id: id('idn_side'),
          accountId: id('acc_side'),
          name: 'Alex at Paper Kite',
          address: ME_SIDE.address,
          isDefault: true,
          providerConfirmed: false,
          signatureText: null,
        },
      ],
      sync: sync(now, {
        phase: 'backoff',
        lastSuccessAt: new Date(now - 26 * MIN).toISOString(),
        nextRetryAt: new Date(now + 3 * MIN).toISOString(),
        errorCategory: 'transient',
        errorMessage: 'The mail server did not respond. Retrying automatically.',
        tls: {
          protocol: 'TLSv1.3',
          cipher: 'TLS_CHACHA20_POLY1305_SHA256',
          keyExchangeGroup: 'X25519MLKEM768',
          postQuantum: true,
        },
      }),
      createdAt: created,
    },
  ];
}

/* ---------------------------------------------------------------- mailboxes */

function mb(
  accountId: string,
  key: string,
  name: string,
  role: MailboxRole | null,
  kind: 'folder' | 'label',
  path: string[] = [name],
  parentKey: string | null = null,
): Mailbox {
  return {
    id: id(`mb_${accountId}_${key}`),
    accountId: id(`acc_${accountId}`),
    kind,
    role,
    name,
    path,
    parentId: parentKey ? id(`mb_${accountId}_${parentKey}`) : null,
    selectable: true,
    unreadCount: 0,
    totalCount: 0,
  };
}

export function seedMailboxes(): Mailbox[] {
  return [
    mb('personal', 'inbox', 'Inbox', 'inbox', 'folder'),
    mb('personal', 'archive', 'Archive', 'archive', 'folder'),
    mb('personal', 'drafts', 'Drafts', 'drafts', 'folder'),
    mb('personal', 'sent', 'Sent', 'sent', 'folder'),
    mb('personal', 'junk', 'Junk', 'junk', 'folder'),
    mb('personal', 'trash', 'Trash', 'trash', 'folder'),
    mb('personal', 'receipts', 'Receipts', null, 'folder'),
    mb('personal', 'travel', 'Travel', null, 'folder'),
    mb('personal', 'lisbon', 'Lisbon 2026', null, 'folder', ['Travel', 'Lisbon 2026'], 'travel'),
    mb('personal', 'family', 'Family', null, 'folder'),
    mb('work', 'inbox', 'Inbox', 'inbox', 'label'),
    mb('work', 'all', 'All Mail', 'all', 'label'),
    mb('work', 'drafts', 'Drafts', 'drafts', 'label'),
    mb('work', 'sent', 'Sent', 'sent', 'label'),
    mb('work', 'junk', 'Spam', 'junk', 'label'),
    mb('work', 'trash', 'Trash', 'trash', 'label'),
    mb('work', 'projects', 'Projects', null, 'label'),
    mb('work', 'atlas', 'Atlas', null, 'label', ['Projects', 'Atlas'], 'projects'),
    mb(
      'work',
      'harbor',
      'Harbor redesign',
      null,
      'label',
      ['Projects', 'Harbor redesign'],
      'projects',
    ),
    mb('work', 'hiring', 'Hiring', null, 'label'),
    mb('work', 'finance', 'Finance', null, 'label'),
    mb('side', 'inbox', 'Inbox', 'inbox', 'folder'),
    mb('side', 'drafts', 'Drafts', 'drafts', 'folder'),
    mb('side', 'sent', 'Sent', 'sent', 'folder'),
    mb('side', 'junk', 'Junk', 'junk', 'folder'),
    mb('side', 'trash', 'Trash', 'trash', 'folder'),
    mb('side', 'clients', 'Clients', null, 'folder'),
    mb('side', 'invoices', 'Invoices', null, 'folder'),
  ];
}

/* ------------------------------------------------------------------- people */

const P = {
  maya: { name: 'Maya Chen', address: 'maya.chen@work.example.org' },
  jonas: { name: 'Jonas Weber', address: 'jonas.weber@work.example.org' },
  priya: { name: 'Priya Raman', address: 'priya@work.example.org' },
  tomas: { name: 'Tomás Álvarez', address: 'tomas.alvarez@example.com' },
  leila: { name: 'ليلى حداد', address: 'leila.haddad@example.org' },
  noa: { name: 'נועה כהן', address: 'noa@example.org' },
  wang: { name: '王小明', address: 'xiaoming.wang@example.com' },
  kostas: {
    name: 'Dr. Konstantinos Papadopoulos-Michailidis, Office of Shared Infrastructure Planning',
    address: 'k.papadopoulos-michailidis@infrastructure.university.example',
  },
  bot: { name: 'Build Bot', address: 'ci@builds.example.net' },
  calendar: { name: 'Calendar', address: 'calendar-notification@work.example.org' },
  notes: { name: 'Field Notes Weekly', address: 'issue@fieldnotes.example.com' },
  bank: { name: 'Statements', address: 'statements@bank.example.com' },
  sam: { name: 'Sam Okafor', address: 'sam.okafor@example.net' },
  elena: { name: 'Elena Petrova', address: 'elena@example.org' },
  grace: { name: 'Grace Kim', address: 'grace.kim@example.com' },
  shop: { name: 'Order updates', address: 'no-reply@shop.example.com' },
  travel: { name: 'Travel desk', address: 'trips@travel.example.net' },
  ines: { name: 'Inês Moreira', address: 'ines@studio.example.org' },
  dev: { name: null, address: 'devon.marsh@example.com' },
  hr: { name: 'People Team', address: 'people@work.example.org' },
  mom: { name: 'Mom', address: 'carmen.rivera@example.net' },
  oliver: { name: 'Oliver Brandt', address: 'oliver@client.example.com' },
} satisfies Record<string, EmailAddress>;

/* ------------------------------------------------------------ curated seeds */

interface Curated {
  acct: 'personal' | 'work' | 'side';
  subject: string;
  from: EmailAddress[];
  ago: number;
  text: string;
  quote?: string;
  unread?: boolean;
  starred?: boolean;
  pinned?: boolean;
  priority?: Priority;
  location?: Location;
  labels?: string[];
  attachments?: SeedMessage['attachments'];
  bodyKind?: BodyKind;
  blockedImages?: number;
  snoozedFor?: number;
  topic?: Topic;
  /** A seeded app-only folder (`fld_<key>`). */
  folder?: 'travel' | 'receipts';
  pending?: boolean;
  failed?: boolean;
  cc?: EmailAddress[];
}

const pdf = (filename: string, kb: number) => ({
  filename,
  mimeType: 'application/pdf',
  sizeBytes: kb * 1024,
});
const img = (filename: string, kb: number) => ({
  filename,
  mimeType: 'image/jpeg',
  sizeBytes: kb * 1024,
});

const CURATED: Curated[] = [
  {
    acct: 'work',
    subject: 'Q3 roadmap review: notes and next steps',
    from: [P.maya, P.jonas, P.maya],
    ago: 14 * MIN,
    text: 'Thanks everyone for the time today. I attached the deck and a one-page summary of what we agreed. The two open questions are the migration window and who owns the onboarding metrics. Could each of you add your notes to the summary by Thursday?',
    quote: 'Let’s keep the review to 45 minutes and leave the last ten for open questions.',
    unread: true,
    pinned: true,
    labels: ['projects', 'atlas'],
    attachments: [pdf('roadmap-q3-review.pdf', 2310), pdf('summary.pdf', 184)],
    cc: [P.priya],
  },
  {
    acct: 'personal',
    subject: 'Issue 142: Small tools, long walks',
    from: [P.notes],
    ago: 52 * MIN,
    text: 'This week: why the best tools disappear into the work, a reader’s map of quiet coastal paths, and a short note on keeping a paper notebook next to your keyboard.',
    unread: true,
    bodyKind: 'newsletter',
    blockedImages: 4,
  },
  {
    acct: 'work',
    subject: 'Interview loop for the design engineer role',
    from: [P.priya],
    ago: 1.6 * HOUR,
    text: 'We have four candidates for the onsite loop next week. I’d love for you to take the systems conversation on Tuesday and Wednesday. The scorecard template is linked in the hiring doc.',
    unread: true,
    priority: 'high',
    labels: ['hiring'],
  },
  {
    acct: 'personal',
    subject: 'ملاحظات اجتماع الأمس والخطوات التالية',
    from: [P.leila],
    ago: 2.4 * HOUR,
    text: 'مرحبًا أليكس، أرسلت لك ملخص الاجتماع. هل يمكنك مراجعة الجدول الزمني قبل يوم الخميس؟ شكرًا جزيلًا.',
    unread: true,
  },
  {
    acct: 'work',
    subject: 'Build #4821 failed on main',
    from: [P.bot],
    ago: 3.1 * HOUR,
    text: 'The integration test suite failed in 2 of 214 jobs. First failure: storage migration test timed out after 120 s. Triggered by a merge to main.',
    bodyKind: 'notification',
    unread: false,
  },
  {
    acct: 'personal',
    subject: 'Lisbon trip: apartment options',
    from: [P.tomas, P.leila, P.tomas],
    ago: 4.5 * HOUR,
    text: 'Found three places near the river that fit our dates. The second one has the balcony you liked, but it is a bit further from the tram. Photos attached; let me know which you prefer and I’ll book tonight.',
    starred: true,
    labels: ['lisbon'],
    attachments: [
      img('apartment-1.jpg', 812),
      img('apartment-2.jpg', 1044),
      img('floorplan.jpg', 330),
    ],
    quote: 'Could you look for something with a little outdoor space?',
  },
  {
    acct: 'side',
    subject: '周五的会议安排',
    from: [P.wang],
    ago: 6 * HOUR,
    text: '你好，周五下午三点可以吗？我会把设计稿和报价单一起带来。',
    unread: true,
  },
  {
    acct: 'work',
    subject:
      'Re: Fwd: Request for comments on the proposed revision to the shared infrastructure maintenance schedule for the upcoming academic quarter',
    from: [P.kostas, P.jonas, P.kostas, P.maya, P.kostas],
    ago: 9 * HOUR,
    text: 'Following up on the thread below with the revised schedule. The maintenance windows now avoid exam weeks entirely, and the storage migration moves to the second weekend. Please send objections by Friday so we can publish.',
    quote: 'The original proposal placed two windows during exam weeks.',
  },
  {
    acct: 'personal',
    subject: 'Your November statement is ready',
    from: [P.bank],
    ago: 22 * HOUR,
    text: 'Your statement for the period ending November 28 is now available. Sign in to your account to view it. We will never ask for your password by email.',
    bodyKind: 'notification',
    labels: ['receipts'],
  },
  {
    acct: 'side',
    subject: 'Invoice 2026-114 for October',
    from: [P.sam],
    ago: 26 * HOUR,
    text: 'Attached is the invoice for October. Payment terms are 14 days as usual. Thanks again for the quick turnaround on the illustrations.',
    attachments: [pdf('invoice-2026-114.pdf', 96)],
    failed: true,
    labels: ['invoices'],
  },
  {
    acct: 'work',
    subject: 'Quick question about the sync API',
    topic: 'mailing_list',
    from: [P.elena],
    ago: 28 * HOUR,
    text: 'Is the cursor in the list endpoint safe to store between sessions, or should clients always start fresh after a restart? Asking for the mobile prototype.',
    pending: true,
  },
  {
    acct: 'work',
    subject: 'Invitation: Design review (Thu 14:00 – 15:00)',
    from: [P.calendar],
    ago: 30 * HOUR,
    text: 'Maya Chen has invited you to Design review. Thursday 14:00 – 15:00. Room 4B and video link in the event.',
    bodyKind: 'notification',
  },
  {
    acct: 'personal',
    subject: 'סיכום הפגישה ומשימות לשבוע הבא',
    from: [P.noa],
    ago: 2.2 * DAY,
    text: 'היי אלכס, מצורף סיכום קצר של הפגישה. נשמח לקבל ממך הערות עד יום ראשון.',
  },
  {
    acct: 'personal',
    subject: 'Sunday lunch?',
    from: [P.mom],
    ago: 2.6 * DAY,
    text: 'Your aunt is visiting this weekend. Lunch on Sunday around one? Bring the good bread from the bakery near you if you can.',
    starred: true,
    labels: ['family'],
    bodyKind: 'plain',
  },
  {
    acct: 'work',
    subject: 'Benefits enrollment closes December 12',
    from: [P.hr],
    ago: 3.4 * DAY,
    text: 'A reminder that open enrollment for next year closes on December 12. If you do nothing, your current selections carry over.',
    snoozedFor: 2 * DAY,
  },
  {
    acct: 'side',
    subject: 'Brand refresh: second round of sketches',
    from: [P.oliver, P.ines, P.oliver],
    ago: 4.2 * DAY,
    text: 'We narrowed it down to the kite mark and the wordmark with the lighter weight. Can you prepare both on the paper texture for Monday?',
    attachments: [img('sketches-round-2.jpg', 2405)],
    labels: ['clients'],
  },
  {
    acct: 'personal',
    subject: 'Your order has shipped',
    from: [P.shop],
    ago: 5 * DAY,
    text: 'Good news: your order is on its way. Estimated delivery is Wednesday. Track your parcel from your order page.',
    bodyKind: 'notification',
    labels: ['receipts'],
    folder: 'receipts',
  },
  {
    acct: 'personal',
    subject: 'Boarding pass and itinerary',
    from: [P.travel],
    ago: 6 * DAY,
    text: 'Your itinerary is confirmed. Check-in opens 24 hours before departure. Your boarding pass is attached.',
    attachments: [pdf('itinerary.pdf', 140), pdf('boarding-pass.pdf', 88)],
    labels: ['lisbon'],
    bodyKind: 'notification',
    folder: 'travel',
  },
  {
    acct: 'personal',
    subject: 'photos from the hike',
    from: [P.dev],
    ago: 8 * DAY,
    text: 'finally got around to exporting them. the light on the ridge was unreal.',
    attachments: [
      img('ridge.jpg', 3100),
      img('lake.jpg', 2870),
      img('group.jpg', 2650),
      img('trail.jpg', 1980),
    ],
    bodyKind: 'plain',
  },
  {
    acct: 'work',
    subject: 'Offsite logistics',
    from: [P.grace],
    ago: 12 * DAY,
    text: 'Hotel block is confirmed for the 14th to the 16th. Please book travel by Friday and send receipts to finance.',
    location: 'archive',
  },
  {
    acct: 'work',
    subject: 'Updated hiring plan',
    from: [P.priya],
    ago: 2 * HOUR,
    text: 'Sharing the updated plan with headcount by quarter.',
    location: 'drafts',
  },
  {
    acct: 'personal',
    subject: 'You have won a prize!!! Claim now',
    from: [{ name: 'Prize Desk', address: 'winner@prizes.invalid' }],
    ago: 1.2 * DAY,
    text: 'Click to claim your prize before it expires.',
    location: 'junk',
  },
];

/* ---------------------------------------------------- generated background */

const GEN_SENDERS: EmailAddress[] = [
  P.maya,
  P.jonas,
  P.priya,
  P.tomas,
  P.sam,
  P.elena,
  P.grace,
  P.ines,
  P.oliver,
  P.dev,
  P.bot,
  P.shop,
];
const GEN_SUBJECTS = [
  'Notes from the sync',
  'Draft for review',
  'Following up on last week',
  'Contract renewal',
  'Can we move our call?',
  'Weekly metrics',
  'Feedback on the prototype',
  'Release checklist',
  'Lunch next week?',
  'Reading list',
  'Workshop agenda',
  'Expense report',
  'Small change to the plan',
  'Thank you!',
  'Accessibility audit results',
  'Quarterly planning inputs',
];
const GEN_TEXT = [
  'Sharing a few thoughts before we meet. Nothing urgent, but it would help to align on the scope first.',
  'Here is the latest version with your comments addressed. The remaining open item is the timeline.',
  'Could you take a look when you have a moment? I would like to send it out by the end of the week.',
  'Quick update: the numbers look steady, with a small dip midweek that we already understand.',
  'Thanks for the help with this. It made a real difference to the team.',
];

export function seedConversations(now: number, opts: { large?: boolean } = {}): SeedConversation[] {
  const out: SeedConversation[] = [];
  const acctOf = (a: Curated['acct']) => id<AccountId>(`acc_${a}`);
  const meOf = (a: Curated['acct']) => (a === 'work' ? ME_WORK : a === 'side' ? ME_SIDE : ME);

  CURATED.forEach((c, i) => {
    const at = now - c.ago;
    const messages: SeedMessage[] = c.from.map((from, j) => ({
      from,
      to: [meOf(c.acct)],
      cc: c.cc ?? [],
      at: at - (c.from.length - 1 - j) * 3.3 * HOUR,
      text: j === c.from.length - 1 ? c.text : (GEN_TEXT[(i + j) % GEN_TEXT.length] ?? ''),
      quote: j === c.from.length - 1 ? c.quote : undefined,
      attachments: j === c.from.length - 1 ? (c.attachments ?? []) : [],
    }));
    out.push({
      id: id(`cnv_${String(i + 1).padStart(3, '0')}`),
      accountId: acctOf(c.acct),
      subject: c.subject,
      location: c.location ?? 'inbox',
      labels: (c.labels ?? []).map((l) => id<MailboxId>(`mb_${c.acct}_${l}`)),
      unread: c.unread ?? false,
      starred: c.starred ?? false,
      pinned: c.pinned ?? false,
      priority: c.priority ?? 'normal',
      snoozedUntil: c.snoozedFor ? now + c.snoozedFor : null,
      pending: c.pending ?? false,
      failed: c.failed ?? false,
      bodyKind: c.bodyKind ?? 'conversation',
      blockedImages: c.blockedImages ?? 0,
      messages,
      topic:
        c.topic ??
        (c.bodyKind === 'newsletter'
          ? 'newsletter'
          : c.bodyKind === 'notification'
            ? 'notification'
            : null),
      folderId: c.folder ? id<FolderId>(`fld_${c.folder}`) : null,
      folderOptOut: false,
    });
  });

  const rand = rng(42);
  const total = opts.large ? 2000 : 140;
  const accts: Curated['acct'][] = ['personal', 'work', 'work', 'side'];
  for (let i = 0; i < total; i++) {
    const acct = accts[Math.floor(rand() * accts.length)] ?? 'personal';
    const from = GEN_SENDERS[Math.floor(rand() * GEN_SENDERS.length)] ?? P.maya;
    const at = now - 13 * DAY - i * (opts.large ? 3 : 9) * HOUR - Math.floor(rand() * 5 * HOUR);
    const roll = rand();
    out.push({
      id: id(`cnv_g${String(i).padStart(4, '0')}`),
      accountId: acctOf(acct),
      subject: GEN_SUBJECTS[Math.floor(rand() * GEN_SUBJECTS.length)] ?? 'Hello',
      location:
        roll < 0.55
          ? 'inbox'
          : roll < 0.85
            ? acct === 'side'
              ? 'inbox'
              : 'archive'
            : roll < 0.95
              ? 'sent'
              : 'trash',
      labels: [],
      unread: rand() < 0.12,
      starred: rand() < 0.06,
      pinned: false,
      priority: 'normal',
      snoozedUntil: null,
      pending: false,
      failed: false,
      bodyKind: rand() < 0.2 ? 'plain' : 'conversation',
      blockedImages: 0,
      messages: [
        {
          from: roll >= 0.85 && roll < 0.95 ? meOf(acct) : from,
          to: [roll >= 0.85 && roll < 0.95 ? from : meOf(acct)],
          cc: [],
          at,
          text: GEN_TEXT[Math.floor(rand() * GEN_TEXT.length)] ?? '',
          attachments: rand() < 0.1 ? [pdf('document.pdf', 120)] : [],
        },
      ],
    });
  }
  return out;
}

export const messageIdOf = (conv: ConversationId, i: number) => `${conv}_m${i}` as MessageId;

/* ------------------------------------------------------------ app folders */

/** A folder as the fake stores it; counts and rules are computed when listed. */
export type SeedFolder = Omit<Folder, 'unreadCount' | 'totalCount' | 'rules'>;

/** Two synthetic app-only folders: one beside the Inbox, one that skips it. */
export function seedFolders(now: number): { folders: SeedFolder[]; rules: FolderRule[] } {
  const at = new Date(now - 20 * DAY).toISOString();
  return {
    folders: [
      {
        id: id<FolderId>('fld_travel'),
        name: 'Travel',
        colorIndex: 2,
        skipInbox: false,
        position: 0,
        createdAt: at,
        updatedAt: at,
      },
      {
        id: id<FolderId>('fld_receipts'),
        name: 'Receipts',
        colorIndex: 5,
        skipInbox: true,
        position: 1,
        createdAt: at,
        updatedAt: at,
      },
    ],
    rules: [
      {
        id: id<FolderRuleId>('frl_travel_desk'),
        folderId: id<FolderId>('fld_travel'),
        kind: 'sender',
        value: 'trips@travel.example.net',
        accountId: null,
        createdAt: at,
      },
      {
        id: id<FolderRuleId>('frl_shop'),
        folderId: id<FolderId>('fld_receipts'),
        kind: 'domain',
        value: 'shop.example.com',
        accountId: id<AccountId>('acc_personal'),
        createdAt: at,
      },
    ],
  };
}
