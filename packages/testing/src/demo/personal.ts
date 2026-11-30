/**
 * Demo persona "personal": Nora Castellan's private mailbox. Entirely
 * fictional. People, shops, airlines and services are invented; every domain
 * is reserved.
 */
import { makeCsv, makeIcs, makeLandscapePng, makePdf, makeZip } from '../files';
import { person } from '../people';
import type { Random } from '../random';
import { DAY, formatHumanDate, HOUR } from '../time';
import type { ConvScript } from './builder';
import { newsletterHtml, newsletterText, noticeHtml } from './html';
import type { PersonaDefinition } from './persona';
import { personalTemplates } from './templates';

const owner = person('Nora Castellan', 'nora.castellan@example.com', 60);

const contacts = {
  theo: person('Theo Castellan', 'theo.castellan@example.org', 60),
  mum: person('Margit Castellan', 'margit.castellan@example.net', 60),
  iris: person('Iris Okonkwo', 'iris.okonkwo@mail.example', 0),
  priya: person('Priya Raman', 'priya.raman@example.org', 0),
  devika: person('Devika Sund', 'devika@post.example', 60),
  julien: person('Julien Morel', 'julien.morel@courriel.example', 60),
  leila: person('ليلى حداد', 'leila.haddad@example.com', 120),
  samir: person('Samir Haddad', 'samir.haddad@example.com', 120),
  bram: person('Bram Visser', 'bram@visserbouw.example', 60),
  ana: person('Ana Beatriz Lourenço', 'ana.lourenco@example.net', 0),
  maxi: person(
    'Maximiliana Alessandra Throckmorton-Vasquez de la Fuente y Albornoz',
    'maximiliana.tvf@example.org',
    60,
  ),
  tsuchi: person('陶芸工房つち Atelier Tsuchi', 'yoyaku@tsuchi-kobo.example', 540),
  corvane: person('Corvane Airways', 'bookings@corvane-air.example', 0),
  guesthouse: person('Casa do Azulejo Torto', 'reservas@azulejotorto.example', 0),
  rail: person(
    'Bramblewick Rail Customer Notifications and Journey Updates',
    'journeys@bramblewick-rail.example',
    0,
  ),
  residents: person("Alder Court Residents' Association", 'committee@aldercourt.example', 60),
  vet: person('Ferrowmouth Veterinary Clinic', 'reception@ferrowmouth-vets.example', 60),
  postwick: person('Postwick Accounts', 'no-reply@accounts.postwick.example', 0),
  fernhollow: person('Fernhollow Goods', 'hello@news.fernhollow.example', 0),
  dentist: person('Ferrowmouth Dental Practice', 'appointments@ferrowmouth-dental.example', 60),
  garden: person('Alder Court Garden Group', 'garden@aldercourt.example', 60),
  agent: person('Halvorsen Property Management', 'maintenance@halvorsen-pm.example', 60),
  prize: person('Rewards Center', 'rewards@prize-center.invalid', 0),
  invoice: person('Accounts Department', 'billing@pay-portal.invalid', 0),
  invest: person('Wealth Desk', 'desk@quick-returns.invalid', 0),
  streamhub: person('Cinderlight Weekly', 'digest@cinderlight.example', 0),
  bikeshop: person('Velorin Cycle Workshop', 'workshop@velorin-cycles.example', 60),
  choir: person('Eastgate Community Choir', 'singers@eastgate-choir.example', 60),
  museum: person('Harbour Museum of Maps', 'members@harbour-maps-museum.example', 60),
  insurer: person('Wrenfield Home Insurance', 'documents@wrenfield-insurance.example', 60),
} as const;

function personalScripts(ctx: { now: number; rng: Random }): ConvScript[] {
  const { now } = ctx;
  const flightAt = now + 9 * DAY + 7 * HOUR;
  const fh = 'https://img.fernhollow.example/2026/winter';
  const track = 'https://t.fernhollow.example';
  const newsletter = {
    brand: 'FERNHOLLOW GOODS',
    accent: '#7a5c3e',
    preheader: 'Wool throws are back, plus three slow recipes for long evenings.',
    title: 'Winter notes: wool, lamps and long evenings',
    intro:
      'The days are short, so we spent the month on things that make evenings better: heavier throws, warmer light and a few recipes that look after themselves while you read.',
    hero: {
      src: `${fh}/hero-reading-corner.jpg`,
      alt: 'A reading corner with a wool throw and a lamp',
    },
    sections: [
      {
        heading: 'The Moorland throw is back',
        body: 'Woven from undyed wool at a small mill, now in two new colours: lichen and slate. It is heavy enough to matter and soft enough to forget about.',
        image: { src: `${fh}/moorland-throw.jpg`, alt: 'Folded wool throws in green and grey' },
        cta: { label: 'See the throws', href: 'https://click.fernhollow.example/c/8f2a1/throws' },
      },
      {
        heading: 'Light that is kind at 6 pm',
        body: 'Our new linen-shade table lamp uses a warm 2200K bulb. We tested it next to every reading chair in the studio and stopped arguing about which one is best.',
        image: { src: `${fh}/linen-lamp.jpg`, alt: 'A table lamp with a linen shade' },
        cta: { label: 'Meet the lamp', href: 'https://click.fernhollow.example/c/8f2a1/lamp' },
      },
      {
        heading: 'Three slow recipes',
        body: 'White bean and rosemary stew, a pear and walnut loaf, and a spiced apple compote that keeps for a week. Printable cards are on the journal page.',
        cta: {
          label: 'Read the journal',
          href: 'https://click.fernhollow.example/c/8f2a1/journal',
        },
      },
    ],
    footer:
      'You are receiving this because you joined the Fernhollow Goods list. Fernhollow Goods, 12 Mill Lane, Hollowfield.',
    unsubscribeHref: 'https://click.fernhollow.example/u/8f2a1',
    trackingPixel: `${track}/o/8f2a1-nora.gif`,
  };

  const scripts: ConvScript[] = [
    {
      key: 'theo-dinner',
      subject: 'Dinner on Friday?',
      unread: true,
      labels: ['Family'],
      messages: [
        {
          from: 'theo',
          at: '38m',
          text: `Hey Nora,

Are you around on Friday evening? Leni wants to try the new Georgian place on Calder Street, the one with the bread oven in the window. We booked for 7:30 but can move it.

Bring Iris if she is free. They do a big shared table, so the more the better.

Theo`,
        },
      ],
    },
    {
      key: 'mum-garden',
      subject: 'The garden this morning',
      starred: true,
      labels: ['Family'],
      messages: [
        {
          from: 'mum',
          at: '3h12m',
          text: `Morning, love.

The first proper frost came last night and the whole garden went silver. I took a picture before it melted, it only lasted until about nine.

The quince tree finally lost its last leaves. Your father says he will prune it this weekend, which means I will be pruning it next weekend.

Call me on Sunday if you have time. Nothing urgent, I just want to hear how the kitchen is going.

Love,
Mum`,
          html: `<div style="font-family:Georgia,serif;font-size:15px;line-height:1.6">
<p>Morning, love.</p>
<p>The first proper frost came last night and the whole garden went silver. I took a picture before it melted, it only lasted until about nine.</p>
<p><img src="cid:garden-frost.7d21@mail.example" alt="The garden covered in frost" width="480" style="max-width:100%;border-radius:4px"></p>
<p>The quince tree finally lost its last leaves. Your father says he will prune it this weekend, which means I will be pruning it next weekend.</p>
<p>Call me on Sunday if you have time. Nothing urgent, I just want to hear how the kitchen is going.</p>
<p>Love,<br>Mum</p>
</div>`,
          attachments: [
            {
              filename: 'garden-frost.png',
              contentType: 'image/png',
              content: makeLandscapePng(480, 300, 1.2),
              cid: 'garden-frost.7d21@mail.example',
            },
          ],
          tags: ['inline-image'],
        },
      ],
    },
    {
      key: 'book-club',
      subject: 'Thursday Readers: what next?',
      unread: true,
      messages: [
        {
          from: 'iris',
          to: ['me', 'priya', 'devika'],
          at: '4d6h',
          text: `Hello readers,

We finished The Lighthouse Keeper's Almanac with more feelings than expected. Time to pick the next one. My nominations:

1. A Winter at Ferrow Bay, the short novel Priya keeps mentioning
2. Salt and Ledger, the history of the herring trade that sounds dry but apparently is not
3. Something under 250 pages, because December

Vote by Sunday? Next meeting is at mine on the 11th.

Iris`,
        },
        {
          from: 'priya',
          to: ['iris', 'me', 'devika'],
          at: '4d2h',
          text: `Ferrow Bay, obviously. It is 190 pages, so it also counts as option 3.

I can bring the cardamom buns again if nobody objects.

Priya`,
        },
        {
          from: 'devika',
          to: ['iris', 'me', 'priya'],
          at: '3d20h',
          text: `I'm happy with Ferrow Bay. Salt and Ledger can be our January book, when we all have more patience.

Nobody will ever object to the cardamom buns.

D.`,
        },
        {
          from: 'me',
          to: ['iris', 'priya', 'devika'],
          at: '3d9h',
          text: `Ferrow Bay gets my vote too. I have a copy already, happy to lend it after I'm done.

I'll bring the clementines and the good tea. See you on the 11th.

Nora`,
        },
        {
          from: 'iris',
          to: ['me', 'priya', 'devika'],
          at: '2d5h',
          text: `Decided, then: A Winter at Ferrow Bay. Thursday the 11th, 7 pm, my place. Buzz number 4, the door sticks, push hard.

Iris`,
        },
        {
          from: 'priya',
          to: ['iris', 'me', 'devika'],
          at: '7h',
          text: `Halfway through already and I have notes. Brace yourselves.`,
        },
      ],
    },
    {
      key: 'julien-lyon',
      subject: 'Des nouvelles de Lyon',
      messages: [
        {
          from: 'julien',
          at: '6d3h',
          text: `Salut Nora,

Ça fait une éternité ! J'espère que tout va bien de ton côté et que les travaux de la cuisine avancent.

Ici, l'automne a été très doux. Camille et moi avons enfin terminé la rénovation du balcon, et nous avons planté des herbes aromatiques un peu tard dans la saison, mais le thym résiste.

Je serai de passage dans ta ville du 14 au 16 janvier pour une conférence. Un café, ou mieux, un dîner ? Je t'invite cette fois, c'est mon tour.

Je t'embrasse,
Julien`,
        },
        {
          from: 'me',
          at: '5d22h',
          text: `Salut Julien !

Quelle bonne nouvelle. Oui, absolument, le dîner du 15 janvier te convient ? Je connais un petit restaurant près du port qui te plaira.

The kitchen is nearly done (I'll spare you the plumbing saga). Say hello to Camille, and send me a picture of the famous thyme.

À très vite,
Nora`,
        },
      ],
    },
    {
      key: 'leila-dinner',
      subject: 'شكراً على الأمسية الجميلة',
      unread: true,
      messages: [
        {
          from: 'leila',
          at: '1d5h',
          dir: 'rtl',
          text: `مرحباً نورا،

شكراً جزيلاً على العشاء الرائع مساء السبت. كانت الأمسية هادئة وجميلة، وأحببنا الحساء كثيراً. سمير ما زال يتحدث عن الخبز.

نود أن ندعوك إلى بيتنا الأسبوع القادم. هل يناسبك يوم الخميس في السابعة مساءً؟

مع أطيب التحيات،
ليلى`,
          tags: ['rtl'],
        },
      ],
    },
    {
      key: 'kyoto-pottery',
      subject: 'ご予約確認 / Booking confirmation: Wheel-throwing class, 18 March',
      location: 'archive',
      labels: ['Travel'],
      messages: [
        {
          from: 'tsuchi',
          at: '9d4h',
          text: `Nora Castellan 様

この度は陶芸工房つちの体験教室にご予約いただき、誠にありがとうございます。
以下の内容でご予約を承りました。

日時：3月18日（水）14:00〜16:00
内容：電動ろくろ体験（2名様）
場所：京都市東山区（地図は添付のご案内をご覧ください）

作品は焼成後、約一か月でお届けいたします。

Dear Nora,

Thank you for booking a wheel-throwing class with us. Your class is confirmed for Wednesday 18 March, 14:00 to 16:00, for two people. Your pieces will be fired and shipped about one month after the class.

Please wear clothes that can get a little muddy.

陶芸工房つち
Atelier Tsuchi`,
          tags: ['cjk'],
        },
      ],
    },
    {
      key: 'kitchen-quote',
      subject: 'Kitchen: revised quote and timeline',
      starred: true,
      labels: ['House/Renovation'],
      messages: [
        {
          from: 'bram',
          at: '8d2h',
          text: `Hi Nora,

As promised, the revised quote is attached. Main changes from the first version:

- Worktop changed to the oiled oak you picked, which is a little cheaper than the stone
- Extra socket on the island
- Old radiator removed and capped, new one moved under the window

Timeline: demolition can start on the 2nd, two weeks for carcasses and plumbing, then the worktop needs about ten days from template to fitting.

Let me know if you have questions. Happy to walk through it on site.

Best,
Bram Visser
Visser Bouw`,
          attachments: [
            {
              filename: 'Quote-2026-114-Castellan-kitchen.pdf',
              contentType: 'application/pdf',
              content: makePdf({
                title: 'Visser Bouw - Quote 2026-114',
                lines: [
                  'Client: N. Castellan',
                  'Project: Kitchen renovation',
                  '',
                  'Demolition and disposal ........................ 1,450.00',
                  'Carcasses, 9 units, fitted ...................... 4,860.00',
                  'Oiled oak worktop, 3.2 m + island ............... 2,140.00',
                  'Plumbing, sink and dishwasher ................... 1,280.00',
                  'Electrical, 6 sockets + island socket ........... 960.00',
                  'Radiator relocation ............................. 540.00',
                  '',
                  'Total excluding VAT ............................. 11,230.00',
                  '',
                  'Valid for 30 days. This quote is a synthetic demo document.',
                ],
                accent: [0.33, 0.27, 0.2],
              }),
            },
          ],
        },
        {
          from: 'me',
          at: '7d20h',
          text: `Thanks Bram, this looks good. Two questions:

1. Does the island socket need its own circuit, or can it share with the worktop sockets?
2. If demolition starts on the 2nd, when should we expect to be without water?

Nora`,
        },
        {
          from: 'bram',
          at: '7d3h',
          text: `Good questions.

1. It can share. The electrician will check the load but it should be fine.
2. Water will be off for most of day three and a few hours on day eight when the sink goes in. I will text you the evening before each time.

Bram`,
        },
        {
          from: 'me',
          at: '6d21h',
          text: `Perfect. Let's go ahead with the revised quote. I'll sign and send it back tonight.`,
        },
        {
          from: 'bram',
          at: '1d3h',
          text: `Floor plan and the materials list attached, so you can check measurements before we order. The zip has the drawings as PDFs.

Bram`,
          attachments: [
            {
              filename: 'materials-list.csv',
              contentType: 'text/csv',
              content: makeCsv([
                ['Item', 'Quantity', 'Unit', 'Supplier ref', 'Notes'],
                ['Base unit 600mm', 4, 'pcs', 'BU-600', 'Matte white'],
                ['Base unit 400mm', 2, 'pcs', 'BU-400', 'Matte white'],
                ['Wall unit 600mm', 3, 'pcs', 'WU-600', 'Glass front on the left one'],
                ['Oiled oak worktop', 3.2, 'm', 'OK-38', '38mm'],
                ['Island worktop', 1.4, 'm', 'OK-38', 'Rounded corners'],
                ['Brass handles', 9, 'pcs', 'H-BR-128', '128mm centres'],
                ['Undermount sink', 1, 'pcs', 'S-UM-50', ''],
              ]),
            },
            {
              filename: 'kitchen-drawings.zip',
              contentType: 'application/zip',
              content: makeZip(
                [
                  {
                    name: 'floor-plan.pdf',
                    data: makePdf({
                      title: 'Kitchen floor plan',
                      lines: ['Scale 1:50', 'Room: 4.1 m x 3.6 m', 'Island: 1.4 m x 0.9 m'],
                    }),
                  },
                  {
                    name: 'elevations.pdf',
                    data: makePdf({
                      title: 'Kitchen elevations',
                      lines: ['North wall: sink, dishwasher', 'East wall: tall units, oven'],
                    }),
                  },
                  {
                    name: 'README.txt',
                    data: new TextEncoder().encode(
                      'Drawings for the Castellan kitchen. Synthetic demo files.\r\n',
                    ),
                  },
                ],
                now - 1 * DAY,
              ),
            },
          ],
        },
        {
          from: 'me',
          at: '20h',
          draft: true,
          text: `Hi Bram,

Measurements look right to me. One thing: the island worktop says rounded corners, could we do`,
          tags: ['reply-draft'],
        },
      ],
    },
    {
      key: 'porto-weekend',
      subject: 'Porto in December?',
      location: 'archive',
      labels: ['Travel'],
      messages: [
        {
          from: 'me',
          to: ['theo', 'iris'],
          at: '16d4h',
          text: `Wild idea: a long weekend in Porto in December, before everything gets busy. Flights are reasonable if we go Thursday to Sunday.

Who is in?`,
        },
        {
          from: 'iris',
          to: ['me', 'theo'],
          at: '16d1h',
          text: `In. I have been wanting to see the tiles in the train station for years.`,
        },
        {
          from: 'theo',
          to: ['me', 'iris'],
          at: '15d18h',
          text: `Leni is in Copenhagen that week, so I'm in on my own. Can we take the river walk at least once? And I am not climbing every staircase in the city.`,
        },
        {
          from: 'me',
          to: ['theo', 'iris'],
          at: '15d6h',
          text: `Booked the flights for all three of us, details to follow. I found a small guesthouse near the river with three rooms. Staircases optional.`,
        },
      ],
    },
    {
      key: 'corvane-booking',
      subject: `Your trip to Porto is confirmed (booking K7QX2P)`,
      labels: ['Travel'],
      location: 'archive',
      messages: [
        {
          from: 'corvane',
          at: '15d5h',
          html: noticeHtml({
            brand: 'Corvane Airways',
            accent: '#0f5f8c',
            heading: 'Your trip is confirmed',
            paragraphs: [
              'Thank you for booking with Corvane Airways. Your e-ticket receipt is attached.',
              'Online check-in opens 48 hours before departure.',
            ],
            details: [
              ['Booking reference', 'K7QX2P'],
              ['Outbound', `CV 482, ${formatHumanDate(flightAt, 60)}`],
              ['Return', `CV 487, ${formatHumanDate(flightAt + 3 * DAY + 9 * HOUR, 60, true)}`],
              ['Passengers', 'Nora Castellan, Theo Castellan, Iris Okonkwo'],
              ['Fare', 'Light, 1 cabin bag each'],
            ],
            action: {
              label: 'Manage booking',
              href: 'https://www.corvane-air.example/manage/K7QX2P',
            },
            footer: 'Corvane Airways is a fictional airline used in demo data.',
          }),
          text: `Your trip is confirmed.

Booking reference: K7QX2P
Outbound: CV 482, ${formatHumanDate(flightAt, 60)}
Return: CV 487, ${formatHumanDate(flightAt + 3 * DAY + 9 * HOUR, 60)}
Passengers: Nora Castellan, Theo Castellan, Iris Okonkwo

Manage booking: https://www.corvane-air.example/manage/K7QX2P`,
          attachments: [
            {
              filename: 'e-ticket-K7QX2P.pdf',
              contentType: 'application/pdf',
              content: makePdf({
                title: 'Corvane Airways e-ticket K7QX2P',
                lines: [
                  'Passengers: Nora Castellan, Theo Castellan, Iris Okonkwo',
                  `Outbound CV 482  ${formatHumanDate(flightAt, 60)}`,
                  `Return   CV 487  ${formatHumanDate(flightAt + 3 * DAY + 9 * HOUR, 60)}`,
                  'Fare: Light. 1 cabin bag per passenger.',
                  '',
                  'Synthetic demo document. Not valid for travel.',
                ],
                accent: [0.06, 0.37, 0.55],
              }),
            },
          ],
          calendar: {
            method: 'PUBLISH',
            content: makeIcs({
              uid: 'k7qx2p-out@corvane-air.example',
              method: 'PUBLISH',
              start: flightAt,
              end: flightAt + 2 * HOUR + 35 * 60 * 1000,
              summary: 'Flight CV 482 to Porto',
              location: 'Terminal 2',
              organizer: { name: 'Corvane Airways', address: 'bookings@corvane-air.example' },
              stamp: now - 15 * DAY,
            }),
          },
          tags: ['travel', 'calendar'],
        },
      ],
    },
    {
      key: 'corvane-checkin',
      subject: 'Check-in opens soon for CV 482 to Porto',
      labels: ['Travel'],
      unread: true,
      messages: [
        {
          from: 'corvane',
          at: '5h40m',
          text: `Hello Nora,

Your flight CV 482 to Porto departs ${formatHumanDate(flightAt, 60)}. Online check-in opens 48 hours before departure, and we will send your boarding passes as soon as you have checked in.

Booking reference: K7QX2P

Have a good trip,
Corvane Airways`,
        },
      ],
    },
    {
      key: 'guesthouse',
      subject: 'Reserva confirmada: Casa do Azulejo Torto, 3 quartos',
      labels: ['Travel'],
      location: 'archive',
      messages: [
        {
          from: 'guesthouse',
          at: '14d22h',
          text: `Olá Nora,

Obrigado pela sua reserva! Confirmamos três quartos para quatro noites. O pequeno-almoço é servido das 8h às 10h30 na sala junto ao jardim.

Hello Nora, thank you for your booking. Three rooms are confirmed for four nights. Breakfast is served from 8:00 to 10:30 in the garden room. Check-in is from 15:00; if you arrive earlier we are happy to keep your bags.

Até breve,
Inês
Casa do Azulejo Torto`,
        },
      ],
    },
    {
      key: 'rail-works',
      subject: 'Engineering works may affect your Saturday journey',
      location: 'archive',
      messages: [
        {
          from: 'rail',
          at: '11d7h',
          text: `Hello,

Engineering works between Eastgate and Millbrook this Saturday mean some services will be replaced by buses between 07:00 and 13:00. Your booked journey departs after the works finish and should not be affected.

We will email you again if anything changes.

Bramblewick Rail`,
        },
      ],
    },
    {
      key: 'residents-agm',
      subject:
        "Reminder: annual general meeting of the Alder Court Residents' Association, including the vote on the courtyard planting scheme, the bicycle storage proposal and the revised recycling rota for the coming year",
      messages: [
        {
          from: 'residents',
          to: ['me'],
          at: '2d8h',
          text: `Dear residents,

This is a reminder that the annual general meeting takes place on Tuesday at 19:00 in the community room on the ground floor.

On the agenda:
- The courtyard planting scheme (two options, drawings on the noticeboard)
- The bicycle storage proposal for the old pram shed
- The recycling rota for the coming year
- Election of the committee

Tea and biscuits from 18:45. If you cannot attend you can nominate a proxy by replying to this email.

With best wishes,
The committee`,
          tags: ['long-subject'],
        },
      ],
    },
    {
      key: 'vet-reminder',
      subject: 'Pim is due for his annual vaccination',
      unread: true,
      messages: [
        {
          from: 'vet',
          at: '1d9h',
          text: `Dear Nora,

Our records show that Pim is due for his annual vaccination and health check this month. You can book online or call reception.

As always, please bring him in his carrier, and feel free to bring any questions about his diet. Last time we talked about keeping an eye on his weight, so we will weigh him again.

Kind regards,
Ferrowmouth Veterinary Clinic`,
        },
      ],
    },
    {
      key: 'security-new-signin',
      subject: 'New sign-in to your account',
      messages: [
        {
          from: 'postwick',
          at: '2d1h',
          html: noticeHtml({
            brand: 'Postwick',
            accent: '#9b2c2c',
            heading: 'New sign-in to your account',
            paragraphs: [
              'Your account nora.castellan@example.com was just used to sign in on a new device.',
              'If this was you, you do not need to do anything. If you do not recognise this activity, secure your account now: change your password and review your recent devices.',
            ],
            details: [
              ['Device', 'Firefox on Linux'],
              ['Approximate location', 'Near Millbrook'],
              ['Time', formatHumanDate(now - 2 * DAY - HOUR, 60)],
            ],
            action: {
              label: 'Review activity',
              href: 'https://accounts.postwick.example/security/activity',
            },
            footer:
              'You received this email to let you know about important changes to your account. Postwick is a fictional provider used in demo data.',
          }),
          text: `New sign-in to your account

Your account nora.castellan@example.com was just used to sign in on a new device.

Device: Firefox on Linux
Approximate location: Near Millbrook

If this was you, you do not need to do anything. If not, review your activity:
https://accounts.postwick.example/security/activity`,
          tags: ['security-alert'],
        },
      ],
    },
    {
      key: 'fernhollow-newsletter',
      subject: 'Winter notes: wool, lamps and long evenings',
      unread: true,
      messages: [
        {
          from: 'fernhollow',
          at: '1d1h',
          html: newsletterHtml(newsletter),
          text: newsletterText(newsletter),
          headers: {
            'List-Unsubscribe': '<https://click.fernhollow.example/u/8f2a1>',
            'List-Unsubscribe-Post': 'List-Unsubscribe=One-Click',
            'List-Id': 'Fernhollow Goods news <news.fernhollow.example>',
          },
          tags: ['newsletter', 'remote-images', 'tracking-pixel'],
        },
      ],
    },
    {
      key: 'bouldering',
      subject: 'Bouldering Wednesday?',
      messages: [
        {
          from: 'samir',
          at: '2d22h',
          text: `The new set on the overhang wall went up yesterday. Wednesday after work? I can be there by 18:30.`,
        },
        {
          from: 'me',
          at: '2d20h',
          text: `Yes! 18:30 works. I will bring the chalk you left in my bag in September.`,
        },
        {
          from: 'samir',
          at: '2d19h',
          text: `I wondered where that went. See you there.`,
          quote: false,
        },
      ],
    },
    {
      key: 'parcel-neighbour',
      subject: 'A parcel for you',
      unread: true,
      messages: [
        {
          from: 'maxi',
          at: '1d2h',
          text: `Hello Nora,

A parcel addressed to you was delivered to our flat this morning by mistake. It is quite light and says "fragile, this way up". We are home all evening, so ring the bell whenever suits you.

Warm regards,
Maximiliana (flat 6)`,
          tags: ['long-sender-name'],
        },
      ],
    },
    {
      key: 'mum-sunday',
      subject: 'Sunday call',
      labels: ['Family'],
      location: 'archive',
      messages: [
        {
          from: 'mum',
          at: '6d5h',
          text: `Shall we talk on Sunday around four? Your father wants to show you the bird feeder he built. Be kind about it.`,
        },
        {
          from: 'me',
          at: '6d2h',
          text: `Four is perfect. I will be very kind about the bird feeder. Love you both.`,
        },
      ],
    },
    {
      key: 'dad-70',
      subject: "Ideas for Dad's 70th",
      labels: ['Family'],
      location: 'archive',
      messages: [
        {
          from: 'theo',
          at: '13d5h',
          text: `So. Seventy. Mum says "nothing big", which we both know means "something medium".

My idea: lunch at the boathouse, family plus his walking group, maybe 25 people. I started a guest list, attached. Add anyone I missed?`,
          attachments: [
            {
              filename: 'guest-list.csv',
              contentType: 'text/csv',
              content: makeCsv([
                ['Name', 'Group', 'Confirmed', 'Dietary'],
                ['Margit Castellan', 'Family', 'yes', ''],
                ['Theo Castellan', 'Family', 'yes', ''],
                ['Leni Albright', 'Family', 'yes', 'vegetarian'],
                ['Nora Castellan', 'Family', 'yes', ''],
                ['Walking group (about 8)', 'Friends', 'not yet', 'ask'],
                ['Uncle Felix and Rosa', 'Family', 'not yet', ''],
              ]),
            },
          ],
        },
        {
          from: 'me',
          at: '13d1h',
          text: `Love it. The boathouse is perfect, he talks about their fish soup every year.

Added: the Calloways from next door, and Bruno from his old office. I can do the invitations if you handle the booking.`,
        },
        {
          from: 'theo',
          at: '12d20h',
          text: `Deal. Booked for the Saturday, 12:30, the long room upstairs. They need final numbers a week before.`,
        },
        {
          from: 'me',
          at: '12d18h',
          text: `Brilliant. Invitations will go out this weekend.`,
        },
      ],
    },
    {
      key: 'ana-long-time',
      subject: "It's been too long",
      messages: [
        {
          from: 'ana',
          at: '3d4h',
          text: `Dear Nora,

I was clearing out a box of old notebooks this weekend and found the map we drew of the university library, the one with all the good desks marked with stars. It made me laugh and then it made me realise how long it has been since we properly talked.

Life here is calm. I am still at the museum, now looking after the textile collection, which is as dusty and wonderful as it sounds. Tomás started school in September and has opinions about everything.

Are you still climbing? Still making that terrible coffee?

I would love to catch up properly. A video call some evening, or if you are ever passing through, the spare room is yours.

Um abraço,
Ana`,
        },
        {
          from: 'me',
          to: ['ana'],
          at: '1d6h',
          draft: true,
          text: `Ana! I can't believe you still have that map. I think about the third-floor window desk at least once a year.

Yes to a video call. How is`,
          tags: ['reply-draft'],
        },
      ],
    },
    {
      key: 'garden-bulbs',
      subject: 'Bulb planting this Saturday',
      location: 'archive',
      messages: [
        {
          from: 'garden',
          to: ['me'],
          at: '10d6h',
          text: `Hello gardeners,

We have 400 bulbs to plant in the courtyard beds this Saturday from 10:00: tulips, crocuses and some alliums for the bees. Bring gloves if you have them; we have trowels and coffee.

Even half an hour helps. See you there,
The garden group`,
        },
      ],
    },
    {
      key: 'coast-photos',
      subject: 'Photos from the coast',
      location: 'archive',
      messages: [
        {
          from: 'iris',
          at: '8d9h',
          text: `Finally sorting the photos from our walk along the coast path. These two are my favourites. The light on the second one was unreal.

Iris`,
          attachments: [
            {
              filename: 'coast-path-morning.png',
              contentType: 'image/png',
              content: makeLandscapePng(320, 200, 0.3),
            },
            {
              filename: 'coast-path-evening.png',
              contentType: 'image/png',
              content: makeLandscapePng(320, 200, 2.4),
            },
          ],
        },
        {
          from: 'me',
          at: '8d4h',
          text: `These are beautiful. The evening one needs to be printed and framed. Can I have the full-size file?`,
        },
      ],
    },
    {
      key: 'radiator',
      subject: 'Radiator in the back bedroom',
      location: 'sent',
      messages: [
        {
          from: 'me',
          to: ['agent'],
          at: '5d3h',
          text: `Hello,

The radiator in the back bedroom of flat 4 is cold at the top and warm at the bottom, even after bleeding it. Could someone take a look this week? I work from home on Tuesdays and Thursdays, so either day is easy.

Thank you,
Nora Castellan
Flat 4, Alder Court`,
        },
      ],
    },
    {
      key: 'recipe-theo',
      subject: 'The lentil soup recipe',
      location: 'sent',
      labels: ['Family'],
      messages: [
        {
          from: 'me',
          to: ['theo'],
          at: '9d8h',
          text: `As requested:

1 onion, 2 carrots, 2 sticks of celery, chopped small
2 cloves of garlic
250 g red lentils, rinsed
1 tin of tomatoes
1.2 l stock
1 tsp cumin, 1 tsp smoked paprika
Lemon juice and parsley at the end

Soften the vegetables for ten minutes, add the spices for one, then everything else. Simmer 25 minutes. Blend half of it. Do not skip the lemon.

N.`,
        },
      ],
    },
    {
      key: 'christmas-draft',
      subject: 'Christmas plans',
      location: 'drafts',
      messages: [
        {
          from: 'me',
          to: ['mum'],
          at: '2d3h',
          draft: true,
          text: `Hi Mum,

I've been thinking about Christmas. Theo and Leni can come on the 24th, and I could arrive on the 23rd to help with the cooking. Would it be easier if I brought the`,
        },
      ],
    },
    {
      key: 'packing-draft',
      subject: 'Porto packing list',
      location: 'drafts',
      messages: [
        {
          from: 'me',
          to: [],
          at: '4h',
          draft: true,
          text: `- Walking shoes (the good ones)
- Rain jacket
- Adapter? (no, same plugs)
- Book for the flight: Ferrow Bay
- Gift for the guesthouse: tea from the market`,
        },
      ],
    },
    {
      key: 'junk-reward',
      subject: 'Claim your reward points before midnight',
      location: 'junk',
      messages: [
        {
          from: 'prize',
          at: '1d11h',
          text: `Your reward balance of 48,000 points will expire tonight. Claim it now with one click: http://claim.prize-center.invalid/r/88213

This is an automated message.`,
          tags: ['spam'],
        },
      ],
    },
    {
      key: 'junk-invoice',
      subject: 'Re: Overdue invoice 2026-0981',
      location: 'junk',
      messages: [
        {
          from: 'invoice',
          at: '3d14h',
          quote: false,
          text: `Dear customer,

Your invoice is overdue. To avoid a late fee, confirm your payment details at http://pay-portal.invalid/confirm within 24 hours.

Accounts Department`,
          tags: ['spam', 'phishing'],
        },
      ],
    },
    {
      key: 'junk-invest',
      subject: 'A quiet opportunity for selected savers',
      location: 'junk',
      messages: [
        {
          from: 'invest',
          at: '6d10h',
          text: `Selected savers are being offered early access to a fund with guaranteed monthly returns. Places are limited. Reply YES to receive the brochure.`,
          tags: ['spam'],
        },
      ],
    },
    {
      key: 'trash-moviebox',
      subject: 'This week on Cinderlight: twelve new documentaries',
      location: 'trash',
      messages: [
        {
          from: 'streamhub',
          at: '5d8h',
          text: `Twelve new documentaries arrived this week, from deep-sea volcanoes to the history of the bicycle. Start watching from your list.

Cinderlight Weekly is a fictional service used in demo data.`,
        },
      ],
    },
    {
      key: 'dentist',
      subject: 'Appointment reminder: check-up and hygiene',
      location: 'archive',
      messages: [
        {
          from: 'dentist',
          at: '4d9h',
          text: `Dear Nora Castellan,

This is a reminder of your appointment on ${formatHumanDate(now + 6 * DAY + 2 * HOUR, 60)} with Dr. Albright (check-up and hygiene, 45 minutes).

If you need to reschedule, please let us know at least 24 hours in advance.

Ferrowmouth Dental Practice`,
          calendar: {
            method: 'PUBLISH',
            content: makeIcs({
              uid: 'appt-55120@ferrowmouth-dental.example',
              method: 'PUBLISH',
              start: now + 6 * DAY + 2 * HOUR,
              end: now + 6 * DAY + 2 * HOUR + 45 * 60 * 1000,
              summary: 'Dentist: check-up and hygiene',
              location: 'Ferrowmouth Dental Practice, 2nd floor',
              organizer: {
                name: 'Ferrowmouth Dental Practice',
                address: 'appointments@ferrowmouth-dental.example',
              },
              stamp: now - 4 * DAY,
            }),
          },
          tags: ['calendar'],
        },
      ],
    },

    {
      key: 'podcast',
      subject: 'An episode for your commute',
      messages: [
        {
          from: 'iris',
          at: '2d7h',
          text: `Listened to an episode about the people who maintain lighthouses on remote islands, and thought of you immediately. It is the one called "The Last Keepers", about forty minutes. Perfect for a train ride.

Iris`,
        },
      ],
    },
    {
      key: 'sofa-move',
      subject: 'Sofa logistics',
      location: 'archive',
      labels: ['Family'],
      messages: [
        {
          from: 'theo',
          at: '18d3h',
          text: `Any chance you could help us carry the new sofa up on Saturday morning? Third floor, no lift, one very narrow turn. I will provide pastries and eternal gratitude.`,
        },
        {
          from: 'me',
          at: '18d1h',
          text: `I'm in. I'll bring gloves and my measuring tape, because I do not trust that narrow turn.`,
        },
        {
          from: 'theo',
          at: '17d22h',
          text: `This is why you are the favourite sibling. 9:30?`,
          quote: false,
        },
      ],
    },
    {
      key: 'bike-ready',
      subject: 'Your bike is ready for collection',
      unread: true,
      messages: [
        {
          from: 'bikeshop',
          at: '2h10m',
          text: `Hi Nora,

Your bike is ready. We replaced the rear brake pads and the chain, and trued the front wheel. The gears are adjusted too, so the click into third should be clean again.

We are open until 18:00 today and 10:00 to 16:00 tomorrow.

Velorin Cycle Workshop`,
        },
      ],
    },
    {
      key: 'choir',
      subject: 'Rehearsal schedule for the winter concert',
      location: 'archive',
      messages: [
        {
          from: 'choir',
          to: ['me'],
          at: '12d4h',
          text: `Dear singers,

The rehearsal schedule for the winter concert is below. Please bring your folders and a pencil every week.

Tuesdays, 19:30 to 21:30, church hall
Extra rehearsal on Saturday the 12th, 14:00 to 17:00
Dress rehearsal on the day of the concert, 16:00

Altos, please look again at bars 40 to 56 of the second piece.

Thank you,
Eastgate Community Choir`,
        },
      ],
    },
    {
      key: 'quince-jelly',
      subject: 'The quince jelly recipe',
      location: 'archive',
      labels: ['Family'],
      messages: [
        {
          from: 'mum',
          at: '14d6h',
          text: `You asked, so here it is, from your grandmother's card:

Wash and chop the quinces, skins and cores included. Cover with water and simmer until soft, about an hour. Strain overnight through a cloth, and do not squeeze it or it goes cloudy. For every 600 ml of juice, 450 g of sugar. Boil hard until it sets on a cold plate.

The colour turns from yellow to pink while it boils. That is the best part.

Mum`,
        },
      ],
    },
    {
      key: 'devika-news',
      subject: 'Some news',
      location: 'archive',
      starred: true,
      messages: [
        {
          from: 'devika',
          at: '10d2h',
          text: `Nora,

I wanted you to hear it from me before book club: I got the job at the botanical garden. I start in February, looking after the glasshouse collection.

Thank you for reading my application three times and for telling me to keep the paragraph about the orchids. You were right.

D.`,
        },
        {
          from: 'me',
          at: '10d',
          text: `Devika, that is wonderful! They are lucky to have you. We are celebrating at book club, I am bringing something with bubbles.`,
        },
      ],
    },
    {
      key: 'museum-membership',
      subject: 'Your membership renews next month',
      location: 'archive',
      messages: [
        {
          from: 'museum',
          at: '7d6h',
          text: `Dear Nora,

Thank you for another year as a member of the Harbour Museum of Maps. Your membership renews automatically next month. Members get free entry to the spring exhibition, "Charting the Coast", which opens in March.

Harbour Museum of Maps`,
        },
      ],
    },
    {
      key: 'insurance-docs',
      subject: 'Your home insurance documents',
      location: 'archive',
      labels: ['Receipts'],
      messages: [
        {
          from: 'insurer',
          at: '19d4h',
          text: `Dear Ms Castellan,

Thank you for renewing your home contents policy. Your policy documents are attached. Please check that the details are correct and keep them somewhere safe.

Wrenfield Home Insurance`,
          attachments: [
            {
              filename: 'policy-schedule-TH-882104.pdf',
              contentType: 'application/pdf',
              content: makePdf({
                title: 'Wrenfield Home Insurance - Policy schedule',
                lines: [
                  'Policy number: TH-882104',
                  'Policyholder: Nora Castellan',
                  'Cover: Home contents',
                  'Period: 12 months',
                  '',
                  'Synthetic demo document. Not a real policy.',
                ],
                accent: [0.12, 0.35, 0.42],
              }),
            },
          ],
        },
      ],
    },
    {
      key: 'spring-climbing-trip',
      subject: 'Climbing trip in spring?',
      messages: [
        {
          from: 'samir',
          at: '1d20h',
          text: `Leila and I are thinking about a long weekend of climbing in April, somewhere with sun and limestone. Four of us would fit in the van. Interested?`,
        },
        {
          from: 'me',
          at: '1d18h',
          text: `Very interested. April is good as long as it is not the week of the 20th. Send me the options and I'll check days off.`,
        },
        {
          from: 'samir',
          at: '1d16h',
          text: `Shortlist coming this weekend. Start training those fingers.`,
          quote: false,
        },
      ],
    },
    {
      key: 'fernhollow-sale',
      subject: 'Last chance: 20% off everything',
      location: 'trash',
      messages: [
        {
          from: 'fernhollow',
          at: '13d5h',
          text: `Our autumn sale ends at midnight. 20% off everything, including the Moorland throws.

Fernhollow Goods`,
        },
      ],
    },
    {
      key: 'moviebox-older',
      subject: 'Your weekly picks are here',
      location: 'trash',
      messages: [
        {
          from: 'streamhub',
          at: '12d8h',
          text: `Five picks for the week ahead, chosen from what you watched recently.

Cinderlight Weekly is a fictional service used in demo data.`,
        },
      ],
    },
  ];
  return [...scripts, ...personalTemplates(ctx)];
}

export const personalPersona: PersonaDefinition = {
  owner,
  contacts,
  labels: ['Family', 'Travel', 'Receipts', 'House', 'House/Renovation'],
  identities: [
    {
      key: 'id-primary',
      name: 'Nora Castellan',
      address: owner.address,
      isDefault: true,
      providerConfirmed: true,
    },
    {
      key: 'id-alias',
      name: 'Nora Castellan',
      address: 'nora@castellan.example',
      isDefault: false,
      providerConfirmed: true,
    },
    {
      key: 'id-unconfirmed',
      name: 'Nora C.',
      address: 'nora.c@oldmail.example',
      isDefault: false,
      providerConfirmed: false,
    },
  ],
  scripts: personalScripts,
};
