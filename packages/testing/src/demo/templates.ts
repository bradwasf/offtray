/**
 * Templated conversations that give the demo inboxes their everyday volume:
 * receipts, shipping updates, library notices, code-review notifications,
 * calendar invitations and digests. Copy varies per item; all senders are
 * fictional and on reserved domains.
 */
import { makeIcs, makePdf } from '../files';
import { person } from '../people';
import type { Random } from '../random';
import { DAY, formatHumanDate, HOUR, MINUTE } from '../time';
import type { ConvScript } from './builder';
import { money, noticeHtml, receiptHtml, receiptText, type ReceiptSpec } from './html';

export const templateContacts = {
  fernhollowShop: person('Fernhollow Goods', 'orders@fernhollow.example', 0),
  lantern: person('Larkhollow Books', 'shop@larkhollow-books.example', 0),
  ember: person('Tallowbrook Coffee Roasters', 'beans@tallowbrook.example', 60),
  cobble: person('Cobbleway Cabs', 'receipts@cobbleway-cabs.example', 60),
  parcel: person('Parcelwren Deliveries', 'tracking@parcelwren.example', 0),
  library: person('Eastgate Public Library', 'notices@eastgate-library.example', 60),
  ledger: person('Saltmarsh Credit Union', 'statements@saltmarsh-cu.example', 60),
  velmora: person('Velmora Energy', 'billing@velmora-energy.example', 60),
  harriers: person('Eastgate Harriers', 'runs@eastgate-harriers.example', 60),
  prints: person('Brightmill Prints', 'studio@brightmill-prints.example', 0),
  forge: person('Forgeyard', 'notifications@forgeyard.example', 0),
  forgeCi: person('Forgeyard CI', 'ci@forgeyard.example', 0),
  stratoloom: person('Stratoloom Hosting', 'invoices@stratoloom.example', 0),
  weekly: person('Platform Weekly', 'platform-weekly@quillmere.example', 60),
  oncall: person('On-call Bot', 'oncall-bot@quillmere.example', 60),
  expenses: person('Quillmere Expenses', 'expenses@quillmere.example', 60),
  quarterly: person('The Ferry Systems Quarterly', 'editor@ferrysystems-quarterly.example', 0),
} as const;

const ago = (ms: number) => {
  const d = Math.floor(ms / DAY);
  const h = Math.floor((ms % DAY) / HOUR);
  const m = Math.max(1, Math.floor((ms % HOUR) / MINUTE));
  return `${d}d${h}h${m}m`;
};

function receiptConv(
  key: string,
  from: keyof typeof templateContacts,
  at: number,
  r: ReceiptSpec,
  subject: string,
  extra: Partial<ConvScript> = {},
): ConvScript {
  return {
    key,
    subject,
    location: 'archive',
    labels: ['Receipts'],
    ...extra,
    messages: [
      { from, at: ago(at), html: receiptHtml(r), text: receiptText(r), tags: ['receipt'] },
    ],
  };
}

export function personalTemplates({ now, rng }: { now: number; rng: Random }): ConvScript[] {
  const out: ConvScript[] = [];
  const r = rng.fork('personal-templates');

  const fernhollowOrders = [
    [{ item: 'Moorland wool throw, lichen', qty: 1, price: 118 }],
    [
      { item: 'Beeswax candles, pair', qty: 2, price: 14.5 },
      { item: 'Linen tea towels, set of 3', qty: 1, price: 24 },
    ],
    [{ item: 'Stoneware mugs, oat', qty: 4, price: 16 }],
  ];
  fernhollowOrders.forEach((lines, i) => {
    const ref = `FH-${48210 + i * 37}`;
    out.push(
      receiptConv(
        `fh-order-${i}`,
        'fernhollowShop',
        (3 + i * 6) * DAY + r.int(1, 20) * HOUR,
        {
          brand: 'Fernhollow Goods',
          accent: '#7a5c3e',
          heading: 'Thank you for your order',
          reference: ref,
          lines,
          shipping: 4.95,
          currency: '€',
          note: 'We will email you when your parcel is on its way. Most orders leave the workshop within two working days.',
          footer: 'Fernhollow Goods, 12 Mill Lane, Hollowfield. Demo data.',
        },
        `Your Fernhollow order ${ref}`,
      ),
    );
  });

  const books = [
    ['A Winter at Ferrow Bay', 14.99],
    ['Salt and Ledger: A History of the Herring Trade', 22.5],
    ['The Patient Garden', 18],
  ] as const;
  books.forEach(([title, price], i) => {
    const ref = `LQ-${7731 + i * 4}`;
    out.push(
      receiptConv(
        `lq-order-${i}`,
        'lantern',
        (2 + i * 5) * DAY + r.int(2, 22) * HOUR,
        {
          brand: 'Larkhollow Books',
          accent: '#2f4858',
          heading: i === 0 ? 'Your book is ready for collection' : 'Order confirmed',
          reference: ref,
          lines: [{ item: title, qty: 1, price }],
          currency: '€',
          note:
            i === 0
              ? 'Your copy is waiting at the counter. We hold reserved books for ten days.'
              : 'Thank you for buying from an independent bookshop. We will let you know when it ships.',
          footer: 'Larkhollow Books. Demo data.',
        },
        i === 0 ? `Ready to collect: ${title}` : `Order ${ref} confirmed`,
        i === 0 ? { location: 'inbox', labels: [] } : {},
      ),
    );
  });

  ['Ethiopia Guji, washed', 'Colombia Huila, honey', 'House espresso blend'].forEach((bean, i) => {
    const ref = `LE-${2210 + i}`;
    out.push(
      receiptConv(
        `ember-${i}`,
        'ember',
        (1 + i * 7) * DAY + r.int(3, 10) * HOUR,
        {
          brand: 'Tallowbrook Coffee Roasters',
          accent: '#b5542c',
          heading: i === 0 ? 'Your December beans ship Thursday' : 'Subscription renewed',
          reference: ref,
          lines: [{ item: `${bean}, 250 g`, qty: 2, price: 9.5 }],
          shipping: 0,
          currency: '€',
          note: 'Roasted on Tuesday, packed on Wednesday, with you by the weekend. Brew notes are on the bag.',
          footer: 'Tallowbrook Coffee Roasters. Demo data.',
        },
        i === 0 ? 'Your December beans ship Thursday' : `Subscription renewed: ${bean}`,
        i === 0 ? { location: 'inbox', labels: [], unread: true } : {},
      ),
    );
  });

  [
    ['Eastgate Station', 'Alder Court', 14.2],
    ['Alder Court', 'Harbour Market', 9.8],
  ].forEach(([fromPlace, toPlace, fare], i) => {
    out.push(
      receiptConv(
        `cab-${i}`,
        'cobble',
        (4 + i * 8) * DAY + r.int(18, 23) * HOUR,
        {
          brand: 'Cobbleway Cabs',
          accent: '#3b3b98',
          heading: `Your ride from ${String(fromPlace)} to ${String(toPlace)}`,
          reference: `CC-${90021 + i * 13}`,
          lines: [
            { item: 'Fare', qty: 1, price: Number(fare) },
            { item: 'Tip', qty: 1, price: 1.5 },
          ],
          currency: '€',
          note: 'Thanks for riding with Cobbleway Cabs.',
          footer: 'Cobbleway Cabs. Demo data.',
        },
        `Your Cobbleway Cabs receipt`,
      ),
    );
  });

  const parcelSteps = [
    [
      'Your parcel is on its way',
      'Your parcel from Fernhollow Goods has left the depot and will arrive tomorrow between 10:00 and 14:00.',
    ],
    [
      'Out for delivery today',
      'Your parcel is out for delivery and should arrive between 11:20 and 12:20. You can leave instructions for the driver.',
    ],
    [
      'Delivered: left with a neighbour',
      'Your parcel was delivered and left with a neighbour at flat 6.',
    ],
    [
      'Your return has been received',
      'We have received your return. The sender will process your refund within five working days.',
    ],
  ];
  parcelSteps.forEach(([subject, body], i) => {
    out.push({
      key: `parcel-${i}`,
      subject: String(subject),
      location: i < 2 ? 'inbox' : 'archive',
      unread: i === 1,
      messages: [
        {
          from: 'parcel',
          at: ago((i === 2 ? 1 : i === 1 ? 1.2 : i === 0 ? 2.3 : 17) * DAY),
          text: `${String(body)}\n\nTracking number: PP${String(731000412 + i * 991)}\nTrack your parcel: https://track.parcelwren.example/PP${731000412 + i * 991}\n\nParcelwren Deliveries`,
          tags: ['shipping'],
        },
      ],
    });
  });

  const library = [
    [
      'Two holds are ready for pickup',
      'Two items you reserved are waiting at the Eastgate branch: "The Patient Garden" and "Maps of Quiet Places". They will be held until next Saturday.',
      '0d20h',
    ],
    [
      'Due soon: 1 item',
      '"Tides and Timetables" is due back in three days. You can renew it once online if nobody else has reserved it.',
      '9d3h',
    ],
    [
      'Your renewal was successful',
      '"Tides and Timetables" has been renewed. The new due date is in three weeks.',
      '6d4h',
    ],
  ];
  library.forEach(([subject, body, at], i) => {
    out.push({
      key: `library-${i}`,
      subject: String(subject),
      location: i === 0 ? 'inbox' : 'archive',
      unread: i === 0,
      messages: [
        {
          from: 'library',
          at: String(at),
          text: `Hello Nora,\n\n${String(body)}\n\nEastgate Public Library`,
        },
      ],
    });
  });

  ['November', 'October'].forEach((month, i) => {
    out.push({
      key: `ledger-${i}`,
      subject: `Your ${month} statement is ready`,
      location: 'archive',
      messages: [
        {
          from: 'ledger',
          at: ago(i === 0 ? 2 * DAY + 5 * HOUR : 20 * DAY),
          html: noticeHtml({
            brand: 'Saltmarsh Credit Union',
            accent: '#1f6f50',
            heading: `Your ${month} statement is ready`,
            paragraphs: [
              'Your monthly statement for the account ending 4821 is now available in online banking.',
              'For your security we never include balances or links to sign in by email. Open the app or type the address yourself.',
            ],
            footer: 'Saltmarsh Credit Union is a fictional institution used in demo data.',
          }),
          text: `Your ${month} statement for the account ending 4821 is now available in online banking.\n\nFor your security we never include balances or sign-in links by email.\n\nSaltmarsh Credit Union`,
        },
      ],
    });
  });

  [0, 1].forEach((i) => {
    const amount = [64.18, 71.4][i] ?? 0;
    const month = ['November', 'October'][i] ?? '';
    out.push({
      key: `velmora-${i}`,
      subject: `Your ${month} energy bill: ${money(amount, '€')}`,
      location: 'archive',
      labels: ['Receipts'],
      messages: [
        {
          from: 'velmora',
          at: ago((5 + i * 14) * DAY + 3 * HOUR),
          text: `Hello Nora,\n\nYour bill for ${month} is ${money(amount, '€')} and will be collected by direct debit on the 15th. Your usage was ${i === 0 ? '6% higher' : '3% lower'} than the same month last year.\n\nThe bill is attached as a PDF.\n\nVelmora Energy`,
          attachments: [
            {
              filename: `velmora-bill-${month.toLowerCase()}.pdf`,
              contentType: 'application/pdf',
              content: makePdf({
                title: `Velmora Energy - ${month} bill`,
                lines: [
                  'Account: VE-0045-2291',
                  'Supply address: Flat 4, Alder Court',
                  '',
                  `Electricity ....................... ${money(amount * 0.62, 'EUR ')}`,
                  `Gas ............................... ${money(amount * 0.38, 'EUR ')}`,
                  `Total ............................. ${money(amount, 'EUR ')}`,
                  '',
                  'Synthetic demo document.',
                ],
                accent: [0.15, 0.45, 0.35],
              }),
            },
          ],
        },
      ],
    });
  });

  const runs = [
    [
      'Sunday long run: river loop, 14 km',
      'Meeting at the boathouse at 9:00. Easy pace, coffee afterwards at the kiosk. The towpath is muddy after the rain, so trail shoes are a good idea.',
      '1d16h',
    ],
    [
      'Thursday intervals moved indoors',
      'The track is closed for resurfacing, so Thursday intervals move to the sports hall. Same time, 19:00. Bring indoor shoes.',
      '7d2h',
    ],
    [
      'Winter relay: teams of four',
      'Sign-ups for the winter relay are open. Teams of four, 5 km each, mixed abilities welcome. Reply to join and we will sort the teams.',
      '15d4h',
    ],
  ];
  runs.forEach(([subject, body, at], i) => {
    out.push({
      key: `harriers-${i}`,
      subject: String(subject),
      location: i === 0 ? 'inbox' : 'archive',
      messages: [
        {
          from: 'harriers',
          to: ['me'],
          at: String(at),
          text: `Hi all,\n\n${String(body)}\n\nSee you out there,\nEastgate Harriers`,
        },
      ],
    });
  });

  out.push({
    key: 'prints-order',
    subject: 'Your prints are on the way',
    location: 'archive',
    messages: [
      {
        from: 'prints',
        at: '11d2h',
        text: `Hello Nora,\n\nYour order of six matte prints (20 x 30 cm) has been printed, checked by hand and packed flat. It should arrive within three working days.\n\nBrightmill Prints`,
      },
    ],
  });

  void now;
  return out;
}

const PRS: Array<{
  n: number;
  title: string;
  author: string;
  events: Array<'review' | 'comment' | 'approved' | 'merged'>;
}> = [
  {
    n: 482,
    title: 'Add fare-zone validation to timetable import',
    author: 'Amara Nwosu',
    events: ['review', 'comment', 'approved'],
  },
  {
    n: 485,
    title: 'Retry departures feed with jittered backoff',
    author: 'Kenji Watanabe',
    events: ['review', 'merged'],
  },
  {
    n: 487,
    title: 'Route editor: keyboard shortcuts for stop reordering',
    author: 'Rafael Duarte',
    events: ['review'],
  },
  {
    n: 488,
    title: 'Migrate fare rules to the new schema (part 1 of 3)',
    author: 'Amara Nwosu',
    events: ['review', 'comment'],
  },
  {
    n: 490,
    title: 'Remove the legacy CSV exporter',
    author: 'Hannah Oyelaran',
    events: ['review', 'approved', 'merged'],
  },
  {
    n: 491,
    title: 'Fix daylight-saving edge case in weekly schedules',
    author: 'Kenji Watanabe',
    events: ['review', 'merged'],
  },
  {
    n: 493,
    title: 'Add dry-run mode to the cutover script',
    author: 'Amara Nwosu',
    events: ['review'],
  },
  {
    n: 494,
    title: 'Bump the map tile cache limit and document it',
    author: 'Rafael Duarte',
    events: ['merged'],
  },
  {
    n: 496,
    title: 'Ridership export: include transfer counts',
    author: 'Hannah Oyelaran',
    events: ['review', 'comment'],
  },
  {
    n: 497,
    title: 'Feature flag for the new booking flow',
    author: 'Lucía Fernández',
    events: ['review', 'approved'],
  },
  {
    n: 499,
    title: 'Alert when the timetable sync lags more than five minutes',
    author: 'Kenji Watanabe',
    events: ['review'],
  },
  {
    n: 501,
    title: 'Accessibility pass on the stop picker',
    author: 'Rafael Duarte',
    events: ['review', 'comment', 'merged'],
  },
  {
    n: 503,
    title: 'Cutover runbook: rollback section',
    author: 'Kenji Watanabe',
    events: ['review'],
  },
  {
    n: 504,
    title: 'Seed data for the winter schedule pilot',
    author: 'Amara Nwosu',
    events: ['merged'],
  },
];

const COMMENTS = [
  'I think this needs a test for the empty-zone case, otherwise looks good.',
  'Could we log the skipped rows count here? It would have saved us an hour last week.',
  'Nice. Small nit: the error message should mention which column failed.',
  'Happy with this once CI is green. The naming in the second file is much clearer now.',
];

export function workTemplates({ now, rng }: { now: number; rng: Random }): ConvScript[] {
  const out: ConvScript[] = [];
  const r = rng.fork('work-templates');

  PRS.forEach((pr, i) => {
    let at = (0.2 + i * 1.35) * DAY + r.int(0, 8) * HOUR;
    const subject = `[quillmere/harbor] ${pr.title} (#${pr.n})`;
    const url = `https://forgeyard.example/quillmere/harbor/pulls/${pr.n}`;
    const messages = pr.events.map((ev, j) => {
      const text =
        ev === 'review'
          ? `${pr.author} requested your review on #${pr.n}: ${pr.title}\n\n${r.int(2, 9)} files changed, +${r.int(20, 400)} -${r.int(5, 120)}\n\nView it on Forgeyard: ${url}`
          : ev === 'comment'
            ? `${pr.author} commented on #${pr.n}:\n\n${COMMENTS[(i + j) % COMMENTS.length] ?? ''}\n\nReply to this email or view it on Forgeyard: ${url}`
            : ev === 'approved'
              ? `Felix Brandt approved #${pr.n}.\n\nView it on Forgeyard: ${url}`
              : `Merged #${pr.n} into main.\n\nView it on Forgeyard: ${url}`;
      const msgAt = at;
      at = Math.max(0.05 * DAY, at - r.int(2, 20) * HOUR);
      return {
        from: 'forge',
        to: ['me'],
        at: ago(msgAt),
        text: `${text}\n\nYou are receiving this because your review was requested.`,
        quote: false,
        headers: {
          'List-Id': 'quillmere/harbor <harbor.quillmere.forgeyard.example>',
          'X-Forgeyard-Reason': j === 0 ? 'review_requested' : 'subscribed',
        },
        tags: ['code-review'],
      };
    });
    out.push({
      key: `pr-${pr.n}`,
      subject,
      location: i < 6 ? 'inbox' : 'archive',
      unread: i < 3,
      labels: ['Projects/Harbor'],
      messages,
    });
  });

  ['nightly integration', 'cutover dry run', 'timetable import e2e'].forEach((job, i) => {
    out.push({
      key: `ci-${i}`,
      subject: `[quillmere/harbor] Run failed: ${job} (main)`,
      location: i === 0 ? 'inbox' : 'trash',
      messages: [
        {
          from: 'forgeCi',
          at: ago((0.6 + i * 4.2) * DAY),
          text: `The ${job} workflow failed on main.\n\nFailed step: ${['integration tests', 'apply migrations', 'import fixtures'][i] ?? ''}\nDuration: ${r.int(3, 18)}m ${r.int(0, 59)}s\n\nView the logs: https://forgeyard.example/quillmere/harbor/runs/${88120 + i * 17}`,
          tags: ['ci'],
        },
      ],
    });
  });

  const meetings = [
    {
      key: 'cal-standup',
      summary: 'Harbor cutover: go/no-go',
      from: 'felix',
      days: 2,
      hour: 10,
      len: 30,
      where: 'Room Ferrow / video',
    },
    {
      key: 'cal-design',
      summary: 'Route editor design critique',
      from: 'rafael',
      days: 3,
      hour: 14,
      len: 60,
      where: 'Studio',
    },
    {
      key: 'cal-customer',
      summary: 'Isles & Sound: winter schedule check-in',
      from: 'lucia',
      days: 4,
      hour: 11,
      len: 45,
      where: 'Video call',
    },
    {
      key: 'cal-retro',
      summary: 'Q4 retrospective',
      from: 'felix',
      days: 8,
      hour: 15,
      len: 60,
      where: 'Room Millbrook',
    },
    {
      key: 'cal-hiring',
      summary: 'Interview debrief: senior backend engineer',
      from: 'hannah',
      days: 1,
      hour: 16,
      len: 30,
      where: 'Room Ferrow',
    },
  ] as const;
  meetings.forEach((m, i) => {
    const start = now - (now % HOUR) + m.days * DAY + (m.hour - 12) * HOUR;
    out.push({
      key: m.key,
      subject: `Invitation: ${m.summary} @ ${formatHumanDate(start, 60)}`,
      location: i < 3 ? 'inbox' : 'archive',
      unread: i === 0,
      tags: ['calendar'],
      messages: [
        {
          from: m.from,
          at: ago((0.4 + i * 1.1) * DAY),
          text: `${m.summary}\nWhen: ${formatHumanDate(start, 60)} (${m.len} minutes)\nWhere: ${m.where}\n\nAccept or decline in your calendar.`,
          calendar: {
            method: 'REQUEST',
            content: makeIcs({
              uid: `${m.key}-${i}@quillmere.example`,
              method: 'REQUEST',
              start,
              end: start + m.len * MINUTE,
              summary: m.summary,
              location: m.where,
              organizer: { name: 'Quillmere Calendar', address: 'calendar@quillmere.example' },
              attendees: [{ name: 'Nora Castellan', address: 'nora@quillmere.example' }],
              stamp: now - (0.4 + i * 1.1) * DAY,
            }),
          },
        },
      ],
    });
  });

  const digests = [
    [
      'Platform Weekly: the departures feed is faster',
      'The departures feed p95 dropped from 840 ms to 310 ms after the connection-pool change. Kenji wrote up what changed and why.',
    ],
    [
      'Platform Weekly: cutover rehearsal results',
      'The second rehearsal finished in 41 minutes with zero data mismatches. One manual step is left in the runbook.',
    ],
    [
      'Platform Weekly: welcome, Tomasz?',
      'Hiring update: two senior backend candidates are in the final round. Thank you to everyone who helped with interviews.',
    ],
  ];
  digests.forEach(([subject, lead], i) => {
    out.push({
      key: `weekly-${i}`,
      subject: String(subject),
      location: i === 0 ? 'inbox' : 'archive',
      messages: [
        {
          from: 'weekly',
          to: ['me'],
          at: ago((1.8 + i * 7) * DAY),
          html: noticeHtml({
            brand: 'Platform Weekly',
            accent: '#4b4fa6',
            heading: String(subject).replace('Platform Weekly: ', ''),
            paragraphs: [
              String(lead),
              'Also this week: on-call handover notes moved to the wiki, the staging database was upgraded, and the build cache now survives runner restarts.',
            ],
            footer:
              'Platform Weekly is written by the platform team at Quillmere. Internal demo data.',
          }),
          text: `${String(lead)}\n\nAlso this week: on-call handover notes moved to the wiki, the staging database was upgraded, and the build cache now survives runner restarts.`,
        },
      ],
    });
  });

  ['October', 'November'].forEach((month, i) => {
    const amount = [412.8, 436.15][i] ?? 0;
    out.push({
      key: `stratoloom-${i}`,
      subject: `Invoice SL-${30117 + i} for ${month}`,
      location: 'archive',
      labels: ['Vendors'],
      messages: [
        {
          from: 'stratoloom',
          at: ago((19 - i * 14) * DAY),
          text: `Hello,\n\nYour invoice for ${month} is attached. Amount due: ${money(amount, '€')}, payable within 30 days.\n\nStratoloom Hosting`,
          attachments: [
            {
              filename: `SL-${30117 + i}.pdf`,
              contentType: 'application/pdf',
              content: makePdf({
                title: `Stratoloom Hosting - Invoice SL-${30117 + i}`,
                lines: [
                  'Customer: Quillmere',
                  `Period: ${month}`,
                  '',
                  `Compute, 6 nodes ............ ${money(amount * 0.7, 'EUR ')}`,
                  `Storage, 2 TB ............... ${money(amount * 0.2, 'EUR ')}`,
                  `Egress ...................... ${money(amount * 0.1, 'EUR ')}`,
                  `Total ....................... ${money(amount, 'EUR ')}`,
                  '',
                  'Synthetic demo document.',
                ],
              }),
            },
          ],
        },
      ],
    });
  });

  const handoffs = [
    'Quiet week. One page on Tuesday night for the departures feed (upstream timeout, resolved itself). No open incidents.',
    'Two pages: certificate renewal warning (renewed) and a disk alert on the staging runner (cleaned up). Follow-up ticket filed for log rotation.',
    'No pages. The new lag alert fired once during the rehearsal, which was expected. Thresholds look right.',
  ];
  handoffs.forEach((note, i) => {
    out.push({
      key: `oncall-${i}`,
      subject: `On-call handover, week ${48 - i}`,
      location: 'archive',
      labels: ['Projects/Harbor'],
      messages: [
        {
          from: 'oncall',
          to: ['me'],
          at: ago((0.9 + i * 7) * DAY),
          text: `${note}\n\nOutgoing: Kenji Watanabe\nIncoming: Amara Nwosu`,
        },
      ],
    });
  });

  ['Client visit: Isles & Sound', 'Team lunch after the rehearsal'].forEach((what, i) => {
    out.push({
      key: `expense-${i}`,
      subject: `Expense approved: ${what}`,
      location: 'archive',
      messages: [
        {
          from: 'expenses',
          at: ago((3.3 + i * 6) * DAY),
          text: `Your expense report "${what}" was approved by Felix Brandt and will be paid with the next payroll.\n\nQuillmere Expenses`,
        },
      ],
    });
  });

  [
    'Winter issue: what ferry timetables teach us about software',
    'Autumn issue: the quiet revolution in harbour scheduling',
  ].forEach((subject, i) => {
    out.push({
      key: `quarterly-${i}`,
      subject: `The Ferry Systems Quarterly - ${subject}`,
      location: 'archive',
      labels: ['Reading'],
      messages: [
        {
          from: 'quarterly',
          to: ['me'],
          at: ago((5 + i * 13) * DAY),
          text: `In this issue:\n\n- Timetables as contracts: why a late change is so expensive\n- Interview: a harbourmaster on twenty years of schedule software\n- Field notes from three small operators who moved off spreadsheets\n\nRead online: https://ferrysystems-quarterly.example/issues/${12 - i}\n\nThe Ferry Systems Quarterly is a fictional publication used in demo data.`,
        },
      ],
    });
  });

  out.push(
    receiptConv(
      'cab-work-0',
      'cobble',
      2.6 * DAY,
      {
        brand: 'Cobbleway Cabs',
        accent: '#3b3b98',
        heading: 'Your ride from Gullstone Harbour Hotel to Isles & Sound Terminal',
        reference: 'CC-90311',
        lines: [{ item: 'Fare', qty: 1, price: 18.4 }],
        currency: '€',
        note: 'Business profile: Quillmere. A copy has been sent to your expense tool.',
        footer: 'Cobbleway Cabs. Demo data.',
      },
      'Your Cobbleway Cabs receipt (business)',
      { labels: ['Vendors'] },
    ),
  );
  return out;
}
