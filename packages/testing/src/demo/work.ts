/**
 * Demo persona "work": Nora Castellan's mailbox at Quillmere, a fictional
 * company building scheduling software for small ferry operators. Entirely
 * fictional; every domain is reserved.
 */
import { makeChartPng, makeCsv, makeIcs, makeLogoPng, makePdf, makePng, makeZip } from '../files';
import { person } from '../people';
import { Random } from '../random';
import { DAY, formatHumanDate, HOUR, MINUTE } from '../time';
import type { ConvScript } from './builder';
import { newsletterHtml, newsletterText, noticeHtml } from './html';
import type { PersonaDefinition } from './persona';
import { workTemplates } from './templates';

const owner = person('Nora Castellan', 'nora@quillmere.example', 60);

const contacts = {
  felix: person('Felix Brandt', 'felix.brandt@quillmere.example', 60),
  amara: person('Amara Nwosu', 'amara.nwosu@quillmere.example', 0),
  kenji: person('Kenji Watanabe', 'kenji.watanabe@quillmere.example', 60),
  lucia: person('Lucía Fernández', 'lucia.fernandez@quillmere.example', 60),
  rafael: person('Rafael Duarte', 'rafael.duarte@quillmere.example', 0),
  hannah: person('Hannah Oyelaran', 'hannah.oyelaran@quillmere.example', 60),
  people: person('Quillmere People Team', 'people@quillmere.example', 60),
  facilities: person('Quillmere Facilities', 'facilities@quillmere.example', 60),
  it: person('Quillmere IT Security', 'it-security@quillmere.example', 60),
  gwen: person('Gwen Pritchard', 'gwen.pritchard@islesandsound.example', 0),
  owen: person('Owen Tremayne', 'owen.tremayne@islesandsound.example', 0),
  chen: person('陈伟 (Chen Wei)', 'chen.wei@baycrossing.example', 480),
  tomasz: person('Tomasz Wiśniewski', 'tomasz.wisniewski@example.net', 60),
  kestrel: person('Kestrelboard', 'updates@news.kestrelboard.example', 0),
  corvane: person('Corvane Airways', 'bookings@corvane-air.example', 0),
  hotel: person('Gullstone Harbour Hotel', 'stay@gullstone-hotel.example', 0),
  seo: person('Rankrocket Partners', 'hello@growth-hacks.invalid', 0),
  quota: person('Mailbox Administrator', 'admin@mailbox-quota.invalid', 0),
} as const;

/** A flat, UI-like mock-up of the route editor used as an inline image. */
function routeEditorMock(): Uint8Array {
  return makePng(480, 280, (x, y) => {
    if (y < 34) return [36, 41, 56];
    if (x < 120) return y % 36 < 30 && y > 44 ? [232, 235, 242] : [246, 247, 250];
    const cx = 300 + Math.sin(y / 30) * 90;
    if (Math.abs(x - cx) < 3) return [55, 114, 207];
    if ((x - 300) ** 2 + (y - 80) ** 2 < 64 || (x - 330) ** 2 + (y - 210) ** 2 < 64)
      return [216, 76, 60];
    return [252, 252, 253];
  });
}

function workScripts(ctx: { now: number; rng: Random }): ConvScript[] {
  const { now } = ctx;
  const cutoverAt = now - (now % HOUR) + 5 * DAY + 2 * HOUR;
  const tripAt = now + 12 * DAY + 6 * HOUR;
  const kb = 'https://img.kestrelboard.example/updates/2026-12';
  const kestrel = {
    brand: 'Kestrelboard',
    accent: '#2b59c3',
    preheader: 'Linked frames, quieter notifications and an offline mode that actually works.',
    title: 'December update: linked frames and a calmer board',
    intro:
      'This month is about focus. Frames can now link across boards, notifications batch themselves, and the offline mode keeps every change until you are back.',
    hero: { src: `${kb}/hero-linked-frames.png`, alt: 'Two boards connected by linked frames' },
    sections: [
      {
        heading: 'Linked frames',
        body: 'Reference a frame from another board and it stays in sync. Edit it once, see it everywhere, with a clear marker showing where it lives.',
        image: { src: `${kb}/linked-frames.png`, alt: 'A frame with a link badge' },
        cta: { label: 'Try linked frames', href: 'https://go.kestrelboard.example/l/dec26/frames' },
      },
      {
        heading: 'Notifications, batched',
        body: 'Instead of a ping per sticky note, you get one digest per board every hour. Mentions still arrive straight away.',
        image: { src: `${kb}/digest.png`, alt: 'A notification digest' },
        cta: {
          label: 'Notification settings',
          href: 'https://go.kestrelboard.example/l/dec26/notify',
        },
      },
      {
        heading: 'Offline that you can trust',
        body: 'Changes made on a train now sync without conflicts in almost every case, and when they do conflict you get a side-by-side view.',
        cta: {
          label: 'Read the release notes',
          href: 'https://go.kestrelboard.example/l/dec26/notes',
        },
      },
    ],
    footer:
      'Kestrelboard is a fictional product used in demo data. You are receiving product updates for your workspace.',
    unsubscribeHref: 'https://go.kestrelboard.example/u/dec26',
    trackingPixel: 'https://pixel.kestrelboard.example/open/dec26-nora.gif',
  };

  const all = ['felix', 'amara', 'kenji', 'lucia', 'rafael'];
  const others = (except: string) => all.filter((p) => p !== except);

  const scripts: ConvScript[] = [
    {
      key: 'harbor-cutover',
      subject: 'Harbor: cutover plan for the timetable service',
      labels: ['Projects/Harbor'],
      starred: true,
      unread: true,
      tags: ['long-thread'],
      messages: [
        {
          from: 'me',
          to: all,
          at: '5d6h',
          text: `Hi all,

Here is the first draft of the cutover plan for moving Isles & Sound onto the new timetable service. Proposed window: ${formatHumanDate(cutoverAt, 60)}, two hours, during their quietest period.

1. Freeze timetable edits in the old system (T-60 min)
2. Final export and import into the new service (T-45)
3. Shadow-compare departures for 30 minutes
4. Switch the public departures feed (T-0)
5. Keep the old system read-only for one week

Open questions: who owns the rollback call, and do we need the customer on the bridge?

Nora`,
        },
        {
          from: 'felix',
          to: others('felix')
            .concat('me')
            .filter((p) => p !== 'felix'),
          at: '5d4h',
          text: `Thanks Nora, this is a solid start.

Rollback call: you, as incident lead for the window. I will be on the bridge but I do not want two people deciding.

Customer on the bridge: yes, Gwen asked for it. Keep them in a separate channel so they are not watching us debug in real time.`,
        },
        {
          from: 'amara',
          at: '5d2h',
          to: ['me'],
          cc: ['felix', 'kenji', 'lucia', 'rafael'],
          text: `Step 2 worries me a little. The last import of their full history took 38 minutes on staging, which leaves very little margin in a 45-minute slot.

Two options: run the historic import the day before and only import the delta during the window, or widen the window to three hours.`,
        },
        {
          from: 'kenji',
          to: ['amara', 'me'],
          cc: ['felix', 'lucia', 'rafael'],
          at: '4d23h',
          text: `+1 to the delta import. I can add a checksum per route so we can prove the historic data matches before we start the window.

Also: the shadow-compare in step 3 needs the new alert thresholds, otherwise we will get paged for every expected mismatch.`,
        },
        {
          from: 'lucia',
          to: ['me'],
          cc: ['felix', 'amara', 'kenji', 'rafael'],
          at: '4d20h',
          text: `From the customer side: Isles & Sound publish their winter schedule on the 1st. If we slip past that, they want to stay on the old system until January. So the date matters more than the window length.

I can ask Gwen whether three hours is acceptable, but I would rather not.`,
        },
        {
          from: 'me',
          to: all,
          at: '4d6h',
          text: `Agreed on all points. Updated plan:

- Historic import the day before (Amara), with per-route checksums (Kenji)
- Window stays two hours; only the delta import runs inside it
- Kenji adjusts alert thresholds for the shadow-compare
- Lucía confirms the date with Gwen, no change to the window length

Rafael, can the route editor show a read-only banner during the freeze?`,
        },
        {
          from: 'rafael',
          to: ['me'],
          cc: ['felix', 'amara', 'kenji', 'lucia'],
          at: '3d22h',
          text: `Yes. I have a banner design from the maintenance work in the spring, I will adapt it. It will say when edits are paused and when they come back, in the operator's local time.`,
        },
        {
          from: 'kenji',
          to: ['me'],
          cc: ['felix', 'amara', 'lucia', 'rafael'],
          at: '3d4h',
          text: `Checksums are in (#499 and #503 for the runbook). First comparison against staging: 1,284 routes, 1,284 matching. The delta import of a typical day takes about four minutes.`,
        },
        {
          from: 'amara',
          to: ['kenji', 'me'],
          cc: ['felix', 'lucia', 'rafael'],
          at: '2d9h',
          text: `Dry-run mode for the cutover script is ready for review (#493). It prints every step and the row counts without writing anything. I would like us to run it at least twice before the real thing.`,
        },
        {
          from: 'lucia',
          to: ['me'],
          cc: ['felix', 'amara', 'kenji', 'rafael'],
          at: '1d22h',
          text: `Gwen confirmed the date and the two-hour window. She will have Owen on the bridge from their operations team. She also asked for a short written summary afterwards that she can forward to their board.`,
        },
        {
          from: 'felix',
          to: ['me'],
          cc: ['amara', 'kenji', 'lucia', 'rafael'],
          at: '1d4h',
          text: `This is in good shape. Let's do a full rehearsal on Wednesday using the dry run, and a go/no-go at 10:00 on the day. Nora, I sent the invite.`,
        },
        {
          from: 'me',
          to: all,
          at: '20h',
          text: `Rehearsal booked for Wednesday 14:00. I have put the final runbook on the wiki and linked it in the invite. If anything in it surprises you, tell me before Wednesday, not during.

Thanks everyone, this came together quickly.`,
        },
        {
          from: 'kenji',
          to: ['me'],
          cc: ['felix', 'amara', 'lucia', 'rafael'],
          at: '2h50m',
          text: `One surprise, sorry: the old system's export rounds departure times to the minute, the new one keeps seconds. Shadow-compare will flag every row unless we round on our side. I will patch the comparison, not the data. Small change, I will have it up this afternoon.`,
        },
      ],
    },
    {
      key: 'design-review',
      subject: 'Design review: route editor, round two',
      labels: ['Projects/Harbor'],
      unread: true,
      messages: [
        {
          from: 'rafael',
          to: ['me', 'lucia'],
          at: '1d2h',
          text: `Hi both,

Round two of the route editor. Main changes since last week: the stop list is now on the left with drag handles, the map takes the remaining width, and conflicts show inline instead of in a dialog.

Screenshot inline, full-size export attached. Comments welcome before Thursday's critique.

Rafael`,
          html: `<div style="font-family:sans-serif;font-size:14px;line-height:1.5">
<p>Hi both,</p>
<p>Round two of the route editor. Main changes since last week: the stop list is now on the left with drag handles, the map takes the remaining width, and conflicts show inline instead of in a dialog.</p>
<p><img src="cid:route-editor-r2@quillmere.example" alt="Route editor, round two" width="480" style="max-width:100%;border:1px solid #ddd"></p>
<p>Full-size export attached. Comments welcome before Thursday's critique.</p>
<p>Rafael<br><img src="cid:quillmere-logo@quillmere.example" alt="Quillmere" width="32" height="32"></p>
</div>`,
          attachments: [
            {
              filename: 'route-editor-r2.png',
              contentType: 'image/png',
              content: routeEditorMock(),
              cid: 'route-editor-r2@quillmere.example',
            },
            {
              filename: 'quillmere-logo.png',
              contentType: 'image/png',
              content: makeLogoPng(64, [43, 89, 120]),
              cid: 'quillmere-logo@quillmere.example',
            },
            {
              filename: 'route-editor-r2-full.png',
              contentType: 'image/png',
              content: routeEditorMock(),
            },
          ],
          tags: ['inline-image'],
        },
        {
          from: 'lucia',
          to: ['rafael', 'me'],
          at: '23h',
          text: `This is much better. The inline conflicts are exactly what operators asked for in the interviews.

One question: can the drag handle also work with the keyboard? Two of the operators we spoke to use the keyboard for almost everything.`,
        },
      ],
    },
    {
      key: 'q1-roadmap',
      subject: 'Q1 roadmap draft for review',
      labels: ['Projects/Harbor'],
      starred: true,
      messages: [
        {
          from: 'lucia',
          to: ['me', 'felix'],
          at: '2d4h',
          text: `Hi Nora, Felix,

Attached is the Q1 roadmap draft. It is deliberately short: three bets, each with a measurable outcome. I would like your comments by Friday so I can share it with the wider team on Monday.

Lucía`,
          attachments: [
            {
              filename: 'Harbor-Q1-roadmap-draft.pdf',
              contentType: 'application/pdf',
              content: makePdf({
                title: 'Harbor - Q1 roadmap (draft)',
                lines: [
                  'Bet 1: Self-serve timetable changes',
                  '  Outcome: operators publish 80% of changes without support',
                  'Bet 2: Disruption messages',
                  '  Outcome: passengers notified within 5 minutes of a delay',
                  'Bet 3: Second pilot operator',
                  '  Outcome: live with one more operator by end of March',
                  '',
                  'Not in Q1: fare payments, multi-language passenger app',
                  '',
                  'Synthetic demo document.',
                ],
                accent: [0.29, 0.31, 0.65],
              }),
            },
          ],
        },
      ],
    },
    {
      key: 'latency-chart',
      subject: 'p95 latency after the connection-pool change',
      location: 'archive',
      labels: ['Projects/Harbor'],
      messages: [
        {
          from: 'kenji',
          to: ['me', 'amara'],
          at: '3d5h',
          text: `Chart attached: daily p95 for the departures feed over the last two weeks. The drop on day 9 is the connection-pool change. We went from about 840 ms to 310 ms and it has held since.

I would like to leave it a few more days before we call it done.`,
          attachments: [
            {
              filename: 'departures-p95-14d.png',
              contentType: 'image/png',
              content: makeChartPng([
                840, 812, 860, 798, 835, 870, 826, 815, 330, 318, 305, 312, 309, 311,
              ]),
            },
          ],
        },
        {
          from: 'me',
          to: ['kenji', 'amara'],
          at: '3d1h',
          text: `That is a lovely cliff. Agreed on waiting a few days. Could you add it to Platform Weekly when you're confident?`,
        },
      ],
    },
    {
      key: 'ridership-export',
      subject: 'Ridership export for the Isles & Sound pilot',
      labels: ['Projects/Harbor'],
      messages: [
        {
          from: 'hannah',
          to: ['me'],
          cc: ['lucia'],
          at: '4d3h',
          text: `Hi Nora,

The ridership export for the pilot routes is attached (October and November, daily totals). Transfers are now included as their own column, per #496.

The Saturday numbers on route 3 look odd; I think that is the festival weekend, but worth checking with Gwen.

Hannah`,
          attachments: [
            {
              filename: 'isles-sound-ridership-oct-nov.csv',
              contentType: 'text/csv',
              content: makeCsv([
                ['date', 'route', 'boardings', 'transfers', 'cancelled_departures'],
                ...Array.from({ length: 24 }, (_, i) => {
                  const r = new Random(`ridership:${i}`);
                  return [
                    new Date(now - (60 - i * 2) * DAY).toISOString().slice(0, 10),
                    (i % 4) + 1,
                    r.int(180, 920),
                    r.int(10, 140),
                    r.int(0, 2),
                  ];
                }),
              ]),
            },
          ],
        },
      ],
    },
    {
      key: 'design-assets',
      subject: 'Icon set and export assets',
      location: 'archive',
      labels: ['Projects/Harbor'],
      messages: [
        {
          from: 'rafael',
          to: ['me'],
          at: '6d5h',
          text: `As promised, the icon set and export assets in one zip: stop, terminal, transfer and disruption icons, plus a README with the colour tokens.`,
          attachments: [
            {
              filename: 'harbor-icons-v3.zip',
              contentType: 'application/zip',
              content: makeZip(
                [
                  { name: 'icons/stop.png', data: makeLogoPng(32, [55, 114, 207]) },
                  { name: 'icons/terminal.png', data: makeLogoPng(32, [43, 89, 120]) },
                  { name: 'icons/transfer.png', data: makeLogoPng(32, [46, 140, 90]) },
                  { name: 'icons/disruption.png', data: makeLogoPng(32, [216, 76, 60]) },
                  {
                    name: 'README.md',
                    data: new TextEncoder().encode(
                      '# Harbor icons v3\r\n\r\nPrimary #3772CF, terminal #2B5978, transfer #2E8C5A, disruption #D84C3C.\r\nSynthetic demo assets.\r\n',
                    ),
                  },
                ],
                now - 6 * DAY,
              ),
            },
          ],
        },
      ],
    },
    {
      key: 'survey-scans',
      subject: 'Depot survey scans (full resolution)',
      starred: true,
      messages: [
        {
          from: 'gwen',
          to: ['me'],
          at: '2d2h',
          text: `Hi Nora,

As discussed, the full-resolution scans of the depot survey are attached so your team can check the berth positions. It is a big file, sorry about that. If it does not come through I can share it another way.

Best regards,
Gwen Pritchard
Operations Planning, Isles & Sound Ferry Co.`,
          largeAttachment: {
            filename: 'depot-survey-scans-full.zip',
            contentType: 'application/zip',
            build: (size) => buildLargeZip(size, now),
          },
        },
      ],
    },
    {
      key: 'winter-import',
      subject: 'Timetable import for the winter schedule',
      unread: true,
      messages: [
        {
          from: 'gwen',
          to: ['me'],
          cc: ['lucia'],
          at: '3d7h',
          text: `Hi Nora,

We have finished the winter schedule on our side. Owen will send the file on Monday. Is the format the same as last time, or should we use the new template from the pilot?

Gwen`,
        },
        {
          from: 'me',
          to: ['gwen'],
          cc: ['lucia'],
          at: '3d3h',
          text: `Hi Gwen,

Please use the new template, it validates fare zones as you go, which should save a round of corrections. If Owen sends it on Monday we will import it into staging the same day and share a preview link.

Nora`,
        },
        {
          from: 'owen',
          to: ['me'],
          cc: ['gwen', 'lucia'],
          at: '9h',
          text: `Hello Nora,

The winter schedule is attached in the new template. Two routes have temporary stops during the harbour works in January; I have marked them in the notes column.

Thanks,
Owen Tremayne
Isles & Sound Ferry Co.`,
          attachments: [
            {
              filename: 'winter-schedule-2027.csv',
              contentType: 'text/csv',
              content: makeCsv([
                ['route', 'stop', 'departure', 'days', 'fare_zone', 'notes'],
                ['1', 'North Quay', '06:40', 'Mon-Sat', 'A', ''],
                ['1', 'Gull Island', '07:05', 'Mon-Sat', 'B', ''],
                ['2', 'North Quay', '08:15', 'Daily', 'A', ''],
                ['2', 'Temporary pontoon', '08:32', 'Daily', 'B', 'January only, harbour works'],
                ['3', 'South Pier', '09:00', 'Sat-Sun', 'C', ''],
              ]),
            },
          ],
        },
        {
          from: 'me',
          to: ['owen'],
          cc: ['gwen', 'lucia'],
          at: '2h',
          draft: true,
          text: `Thanks Owen, got it. We will import this into staging today and`,
          tags: ['reply-draft'],
        },
      ],
    },
    {
      key: 'it-signin-blocked',
      subject: 'Sign-in blocked: unrecognised device',
      unread: true,
      messages: [
        {
          from: 'it',
          to: ['me'],
          at: '1d4h',
          html: noticeHtml({
            brand: 'Quillmere IT Security',
            accent: '#a12a2a',
            heading: 'We blocked a sign-in attempt',
            paragraphs: [
              'Someone tried to sign in to your Quillmere account from a device we do not recognise. The attempt was blocked because it did not pass the second factor.',
              'If this was you, you can ignore this message. If it was not, nothing has been accessed, but please change your password today and tell the security team in the #security channel.',
            ],
            details: [
              ['Account', 'nora@quillmere.example'],
              ['Device', 'Unknown browser on Windows'],
              ['Time', formatHumanDate(now - DAY - 4 * HOUR - 10 * MINUTE, 60)],
              ['Result', 'Blocked at second factor'],
            ],
            footer: 'Quillmere IT will never ask for your password by email.',
          }),
          text: `We blocked a sign-in attempt to nora@quillmere.example from an unrecognised device (unknown browser on Windows). It failed the second factor. Nothing was accessed.

If this was not you, change your password today and tell the security team.

Quillmere IT will never ask for your password by email.`,
          tags: ['security-alert'],
        },
      ],
    },
    {
      key: 'candidate-tomasz',
      subject: 'Application: Senior Backend Engineer (Harbor)',
      labels: ['Hiring'],
      location: 'archive',
      messages: [
        {
          from: 'tomasz',
          to: ['me'],
          at: '12d3h',
          text: `Dear Nora,

I would like to apply for the Senior Backend Engineer role on the Harbor team. For the past six years I have worked on scheduling systems for regional bus operators, most recently leading the migration of a timetable engine to an event-sourced design.

What drew me to Quillmere is the focus on small operators. I have seen how much a good tool changes the day of a three-person planning team.

My CV is attached. I would be glad to talk.

Kind regards,
Tomasz Wiśniewski`,
          attachments: [
            {
              filename: 'Tomasz-Wisniewski-CV.pdf',
              contentType: 'application/pdf',
              content: makePdf({
                title: 'Tomasz Wisniewski - Curriculum Vitae',
                lines: [
                  'Senior Software Engineer, scheduling systems',
                  '',
                  '2020-now   Lead engineer, timetable engine (regional transit)',
                  '2017-2020  Backend engineer, route planning',
                  '2015-2017  Software engineer, logistics',
                  '',
                  'Skills: TypeScript, PostgreSQL, event sourcing, on-call leadership',
                  '',
                  'Fictional candidate. Synthetic demo document.',
                ],
              }),
            },
          ],
        },
        {
          from: 'me',
          to: ['tomasz'],
          at: '11d6h',
          text: `Dear Tomasz,

Thank you for applying. Your background is very relevant to what we are building. Hannah from our team will be in touch to schedule a first conversation.

Best regards,
Nora`,
        },
      ],
    },
    {
      key: 'hiring-loop',
      subject: 'Interview loop for Tomasz',
      labels: ['Hiring'],
      messages: [
        {
          from: 'hannah',
          to: ['me', 'felix'],
          at: '5d2h',
          text: `First call with Tomasz went well. Proposing the full loop next week: system design with Kenji, code review exercise with Amara, and a conversation with you, Nora. Felix, do you want a slot?`,
        },
        {
          from: 'felix',
          to: ['hannah', 'me'],
          at: '5d',
          text: `Twenty minutes at the end is enough for me. Mostly to answer his questions.`,
        },
        {
          from: 'me',
          to: ['hannah', 'felix'],
          at: '4d21h',
          text: `Sounds good. Please put my conversation after the system design, I would like to hear Kenji's notes first.`,
        },
      ],
    },
    {
      key: 'one-on-one-moved',
      subject: 'Our 1:1 moved to Thursday',
      messages: [
        {
          from: 'felix',
          to: ['me'],
          at: '1d7h',
          text: `Hi Nora, I moved our 1:1 to Thursday at 9:30 because of the go/no-go. Same room. Nothing on my list besides the cutover, so bring whatever you want to talk about.`,
          calendar: {
            method: 'REQUEST',
            content: makeIcs({
              uid: 'one-on-one-nora-felix@quillmere.example',
              method: 'REQUEST',
              start: now - (now % DAY) + 3 * DAY + 8 * HOUR + 30 * MINUTE,
              end: now - (now % DAY) + 3 * DAY + 9 * HOUR,
              summary: '1:1 Nora / Felix',
              location: 'Room Ferrow',
              organizer: { name: 'Felix Brandt', address: 'felix.brandt@quillmere.example' },
              attendees: [{ name: 'Nora Castellan', address: 'nora@quillmere.example' }],
              stamp: now - DAY - 7 * HOUR,
            }),
          },
          tags: ['calendar'],
        },
      ],
    },
    {
      key: 'winter-offsite',
      subject: 'Winter offsite: travel and agenda',
      messages: [
        {
          from: 'people',
          to: ['me'],
          at: '7d4h',
          text: `Hello everyone,

The winter offsite is confirmed. Agenda and travel details are attached. Please book travel through the usual tool by Friday so we can keep everyone on the same trains.

Highlights: a half-day on the Q1 roadmap, a session with two of our pilot operators, and a long dinner with no slides.

The People Team`,
          attachments: [
            {
              filename: 'winter-offsite-agenda.pdf',
              contentType: 'application/pdf',
              content: makePdf({
                title: 'Quillmere winter offsite',
                lines: [
                  'Day 1',
                  '  10:00  Arrival and coffee',
                  '  11:00  Q1 roadmap: three bets',
                  '  14:00  Operator panel (Isles & Sound, Bay Crossing Lines)',
                  '  19:00  Dinner',
                  'Day 2',
                  '  09:30  Team sessions',
                  '  13:00  Lunch and departures',
                  '',
                  'Synthetic demo document.',
                ],
              }),
            },
          ],
        },
      ],
    },
    {
      key: 'client-trip',
      subject: 'Booking confirmed: CV 211, Gullstone Harbour Hotel',
      location: 'archive',
      messages: [
        {
          from: 'corvane',
          to: ['me'],
          at: '10d2h',
          text: `Your booking is confirmed.

Booking reference: R4MZ8T
Flight: CV 211, ${formatHumanDate(tripAt, 60)}
Return: CV 214, ${formatHumanDate(tripAt + 2 * DAY + 8 * HOUR, 60)}
Passenger: Nora Castellan
Company profile: Quillmere

Corvane Airways`,
          calendar: {
            method: 'PUBLISH',
            content: makeIcs({
              uid: 'r4mz8t-out@corvane-air.example',
              method: 'PUBLISH',
              start: tripAt,
              end: tripAt + HOUR + 50 * MINUTE,
              summary: 'Flight CV 211',
              organizer: { name: 'Corvane Airways', address: 'bookings@corvane-air.example' },
              stamp: now - 10 * DAY,
            }),
          },
          tags: ['travel', 'calendar'],
        },
      ],
    },
    {
      key: 'hotel',
      subject: 'Your stay at Gullstone Harbour Hotel',
      location: 'archive',
      messages: [
        {
          from: 'hotel',
          to: ['me'],
          at: '10d1h',
          text: `Dear Ms Castellan,

We look forward to welcoming you for two nights. Your room faces the harbour, as requested. Breakfast is from 6:30, which we hope suits an early ferry.

Gullstone Harbour Hotel`,
        },
      ],
    },
    {
      key: 'bay-crossing',
      subject: 'Introduction: Bay Crossing Lines',
      messages: [
        {
          from: 'chen',
          to: ['me'],
          cc: ['lucia'],
          at: '2d6h',
          text: `Dear Nora,

Lucía suggested I write to you directly. Bay Crossing Lines runs four routes across the bay with a fleet of six vessels, and we still plan our timetables in spreadsheets. We heard about your pilot with Isles & Sound at the operators' conference.

Would you have thirty minutes in the next two weeks? Our planning lead, Mei, would join as well.

谢谢，期待您的回复。

Best regards,
Chen Wei
Bay Crossing Lines`,
          tags: ['cjk'],
        },
        {
          from: 'me',
          to: ['chen'],
          cc: ['lucia'],
          at: '2d1h',
          text: `Dear Chen Wei,

Thank you for writing, and thanks to Lucía for the introduction. Happy to talk. Would Tuesday at 10:00 our time work for you and Mei? That should be late afternoon for you.

Best regards,
Nora`,
        },
        {
          from: 'chen',
          to: ['me'],
          cc: ['lucia'],
          at: '1d13h',
          text: `Tuesday at 10:00 your time is perfect. Mei and I look forward to it.

Chen Wei`,
        },
      ],
    },
    {
      key: 'kestrel-update',
      subject: 'December update: linked frames and a calmer board',
      unread: true,
      messages: [
        {
          from: 'kestrel',
          to: ['me'],
          at: '1d6h',
          html: newsletterHtml(kestrel),
          text: newsletterText(kestrel),
          headers: {
            'List-Unsubscribe': '<https://go.kestrelboard.example/u/dec26>',
            'List-Unsubscribe-Post': 'List-Unsubscribe=One-Click',
          },
          tags: ['newsletter', 'remote-images', 'tracking-pixel'],
        },
      ],
    },
    {
      key: 'postmortem',
      subject: 'Postmortem: delayed departures feed on 18 November',
      location: 'archive',
      labels: ['Projects/Harbor'],
      messages: [
        {
          from: 'kenji',
          to: ['me', 'felix', 'amara'],
          at: '11d5h',
          text: `Summary
For 47 minutes on the morning of 18 November the public departures feed served data up to nine minutes old. No departures were wrong, but delays were shown late.

Impact
Passengers on two routes saw on-time departures that were already delayed. Isles & Sound received three complaints.

Cause
The connection pool to the timetable database was exhausted after a slow query held connections during the morning peak. Requests queued instead of failing.

What went well
The lag was noticed by an operator within ten minutes. Rollback of the slow query was quick.

What we are changing
1. Connection-pool size and timeouts (done, see the latency chart)
2. An alert when sync lag exceeds five minutes (#499)
3. The feed shows the data age to operators

No blame, lots of learning. Thanks to everyone who jumped in.

Kenji`,
        },
      ],
    },
    {
      key: 'fare-rules-question',
      subject: 'Quick question on the fare rules migration',
      unread: true,
      messages: [
        {
          from: 'amara',
          to: ['me'],
          at: '6h',
          text: `Do we keep the legacy fare-rule IDs as an alias column after the migration, or drop them? Keeping them makes support easier for a while, dropping them makes the schema cleaner. I lean towards keeping them for one quarter.`,
        },
        {
          from: 'me',
          to: ['amara'],
          at: '5h20m',
          text: `Keep them for one quarter, with a comment and a removal ticket so it does not become permanent. Support will thank you.`,
        },
        {
          from: 'amara',
          to: ['me'],
          at: '5h',
          text: `Perfect, doing that. Ticket filed.`,
          quote: false,
        },
      ],
    },
    {
      key: 'vendor-renewal',
      subject: 'Your Stratoloom plan renews on 1 January',
      labels: ['Vendors'],
      location: 'archive',
      messages: [
        {
          from: 'stratoloom',
          to: ['me'],
          at: '8d1h',
          text: `Hello,

Your Business plan renews on 1 January for another twelve months. No action is needed. If you would like to change plans, you can do so in the billing settings before the renewal date.

Stratoloom Hosting`,
        },
      ],
    },
    {
      key: 'floor-closed',
      subject: 'Third floor closed Monday for flooring work',
      messages: [
        {
          from: 'facilities',
          to: ['me'],
          at: '1d9h',
          text: `Hello all,

The third floor will be closed on Monday while the new flooring goes in. Desks on the second floor are free for the day, and the quiet room is available for calls. Please take anything you need from your desk by Friday evening.

Thank you for your patience,
Facilities`,
        },
      ],
    },
    {
      key: 'open-enrollment',
      subject: 'Open enrollment closes Friday',
      location: 'archive',
      messages: [
        {
          from: 'people',
          to: ['me'],
          at: '9d5h',
          text: `A reminder that benefits enrollment for next year closes on Friday. If you do not make changes, your current choices carry over. The comparison sheet is on the intranet, and we are holding an open Q&A on Wednesday at 12:30.

The People Team`,
        },
      ],
    },
    {
      key: 'thank-you-team',
      subject: 'Thank you for last week',
      location: 'archive',
      messages: [
        {
          from: 'felix',
          to: ['me', 'amara', 'kenji', 'lucia', 'rafael', 'hannah'],
          at: '17d4h',
          text: `Team,

Last week was a lot: an incident, a customer review and a release, all in five days. Everyone stayed calm and kind, and it showed. Thank you.

Lunch on Friday is on me. Hannah has the list of places, please vote.

Felix`,
        },
      ],
    },
    {
      key: 'phased-rollout',
      subject: 'Proposal: phased rollout for spring',
      location: 'sent',
      messages: [
        {
          from: 'me',
          to: ['gwen'],
          cc: ['lucia'],
          at: '6d4h',
          text: `Hi Gwen,

Following our call, attached is a short proposal for the spring rollout: the two island routes first, then the mainland routes once the new pontoon schedule is stable.

Happy to walk through it with Owen whenever suits.

Best,
Nora`,
          attachments: [
            {
              filename: 'Spring-rollout-proposal.pdf',
              contentType: 'application/pdf',
              content: makePdf({
                title: 'Isles & Sound - spring rollout proposal',
                lines: [
                  'Phase 1 (March): island routes 1 and 2',
                  'Phase 2 (April): mainland routes 3 and 4',
                  'Success measure: zero manual timetable corrections for two weeks',
                  '',
                  'Synthetic demo document.',
                ],
              }),
            },
          ],
        },
      ],
    },
    {
      key: 'feedback-summary',
      subject: 'Customer feedback summary, November',
      location: 'sent',
      messages: [
        {
          from: 'me',
          to: ['lucia'],
          bcc: ['felix'],
          at: '3d2h',
          text: `Hi Lucía,

Summary of operator feedback from November:

- Inline conflict warnings: very positive, mentioned by all three operators
- Export to the printed timetable: still too many manual steps
- Requests: keyboard shortcuts, a weekly change log

I think the export work deserves a slot in Q1. Let's discuss on Thursday.

Nora`,
          tags: ['bcc'],
        },
      ],
    },
    {
      key: 'rubric-draft',
      subject: 'Hiring rubric changes',
      location: 'drafts',
      messages: [
        {
          from: 'me',
          to: ['felix', 'hannah'],
          at: '2d1h',
          draft: true,
          text: `Hi both,

After the last two loops I think our rubric over-weights the system design round. Proposal:

- Split "communication" into its own row
- Make the code review exercise worth the same as system design
-`,
        },
      ],
    },
    {
      key: 'thursday-agenda-draft',
      subject: 'Agenda for Thursday',
      location: 'drafts',
      messages: [
        {
          from: 'me',
          to: [],
          at: '1h',
          draft: true,
          text: `1. Cutover rehearsal: what surprised us
2. Export work for Q1?
3. Bay Crossing Lines intro call`,
        },
      ],
    },
    {
      key: 'junk-seo',
      subject: 'Page one of search results in 30 days, guaranteed',
      location: 'junk',
      messages: [
        {
          from: 'seo',
          to: ['me'],
          at: '2d11h',
          text: `Hi there,

We noticed your website could rank much higher. Our team guarantees first-page results in 30 days or your money back. Reply to book a free audit.

Rankrocket Partners`,
          tags: ['spam'],
        },
      ],
    },
    {
      key: 'junk-quota',
      subject: 'Your mailbox is almost full',
      location: 'junk',
      messages: [
        {
          from: 'quota',
          to: ['me'],
          at: '5d9h',
          text: `Your mailbox has reached 98% of its quota. To keep receiving email, verify your account at http://mailbox-quota.invalid/verify within 12 hours.

Mailbox Administrator`,
          tags: ['spam', 'phishing'],
        },
      ],
    },
    {
      key: 'trash-cancelled',
      subject: 'Cancelled: Harbor weekly sync',
      location: 'trash',
      messages: [
        {
          from: 'lucia',
          to: ['me'],
          at: '7d1h',
          text: `Cancelling this week's sync, most of us are in the rehearsal anyway. Updates in the channel instead.`,
        },
      ],
    },

    {
      key: 'lunch-vote',
      subject: 'Lunch vote results',
      location: 'archive',
      messages: [
        {
          from: 'hannah',
          to: ['me', 'amara', 'kenji', 'lucia', 'rafael', 'felix'],
          at: '16d2h',
          text: `The people have spoken: the noodle bar by the harbour, 12:30 on Friday. Seven votes to two. The two of you who voted for the salad place know who you are.`,
        },
      ],
    },
    {
      key: 'security-training',
      subject: 'Annual security training due in 14 days',
      messages: [
        {
          from: 'it',
          to: ['me'],
          at: '3d6h',
          text: `Hello Nora,

Your annual security awareness training is due in 14 days. It takes about 25 minutes and covers phishing, device security and reporting incidents. You can find it in the learning portal on the intranet.

Quillmere IT Security`,
        },
      ],
    },
    {
      key: 'pairing-part-2',
      subject: 'Pairing on fare rules part 2?',
      messages: [
        {
          from: 'amara',
          to: ['me'],
          at: '22h',
          text: `Part 2 of the fare rules migration touches the zone mapping you wrote last year. Could we pair for an hour on Friday morning? I would rather ask the questions once than guess.`,
        },
        {
          from: 'me',
          to: ['amara'],
          at: '21h',
          text: `Gladly. Friday 10:00, the small room. Fair warning: past me left some interesting comments in there.`,
        },
      ],
    },
    {
      key: 'bike-room',
      subject: 'New access cards for the bike room',
      location: 'archive',
      messages: [
        {
          from: 'facilities',
          to: ['me'],
          at: '15d3h',
          text: `Hello all,

The bike room now uses the same access card as the front door. Your card has been updated, so no action is needed. If the door does not open for you, let us know and we will check it.

Facilities`,
        },
      ],
    },
    {
      key: 'webinar',
      subject: 'Webinar invitation: scaling your timetables',
      location: 'trash',
      messages: [
        {
          from: 'stratoloom',
          to: ['me'],
          at: '9d2h',
          text: `Join our product team for a 45-minute webinar on hosting scheduling workloads. Register on our website.

Stratoloom Hosting`,
        },
      ],
    },
  ];
  return [...scripts, ...workTemplates(ctx)];
}

/**
 * The honest very large attachment: a valid stored ZIP of exactly `size`
 * bytes whose entries hold deterministic filler. Only built on demand.
 */
export function buildLargeZip(size: number, now: number): Uint8Array {
  const names = [
    'scans/berth-north.dat',
    'scans/berth-south.dat',
    'scans/slipway.dat',
    'scans/README.txt',
  ];
  const overhead = names.reduce((n, name) => n + 30 + 46 + 2 * Buffer.byteLength(name), 0) + 22;
  const dataTotal = Math.max(0, size - overhead);
  const readme = new TextEncoder().encode(
    'Synthetic filler data standing in for full-resolution scans.\r\n',
  );
  const rest = Math.max(0, dataTotal - readme.length);
  const chunk = Math.floor(rest / 3);
  const sizes = [chunk, chunk, rest - 2 * chunk];
  const rng = new Random('large-attachment-filler');
  const entries = sizes.map((s, i) => ({ name: names[i] ?? `scan-${i}.dat`, data: rng.bytes(s) }));
  entries.push({
    name: names[3] ?? 'README.txt',
    data: readme.slice(0, Math.min(readme.length, dataTotal)),
  });
  const zip = makeZip(entries, now - 2 * DAY);
  if (zip.length !== size) {
    // Sizes too small to hold the ZIP structure: fall back to exact-length filler.
    return new Random('large-attachment-fallback').bytes(size);
  }
  return zip;
}

export const workPersona: PersonaDefinition = {
  owner,
  contacts,
  labels: ['Projects', 'Projects/Harbor', 'Hiring', 'Vendors', 'Reading'],
  identities: [
    {
      key: 'id-primary',
      name: 'Nora Castellan',
      address: owner.address,
      isDefault: true,
      providerConfirmed: true,
    },
    {
      key: 'id-team',
      name: 'Harbor Team',
      address: 'harbor-team@quillmere.example',
      isDefault: false,
      providerConfirmed: true,
    },
    {
      key: 'id-unconfirmed',
      name: 'Nora Castellan',
      address: 'nora.castellan@quillmere-labs.example',
      isDefault: false,
      providerConfirmed: false,
    },
  ],
  scripts: workScripts,
};
