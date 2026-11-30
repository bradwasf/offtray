/**
 * Fictional people and addresses. Names are combined from neutral first and
 * last name pools; any resemblance to a real person is coincidental. Every
 * address uses a reserved domain (see `reserved.ts`).
 */
import type { EmailAddress } from '@offtray/contracts';
import type { Random } from './random';

export interface Person extends EmailAddress {
  name: string;
  /** Zone offset in minutes used for this person's Date headers. */
  tz: number;
}

const FIRST = [
  'Amara',
  'Bastian',
  'Camille',
  'Dario',
  'Elif',
  'Farah',
  'Gideon',
  'Hana',
  'Ilse',
  'Jonah',
  'Kaito',
  'Lucia',
  'Mateo',
  'Nadia',
  'Oskar',
  'Priya',
  'Quentin',
  'Rosa',
  'Soren',
  'Talia',
  'Uma',
  'Viktor',
  'Wren',
  'Ximena',
  'Yusuf',
  'Zara',
  'Anouk',
  'Bruno',
  'Celeste',
  'Desmond',
  'Esme',
  'Felix',
  'Greta',
  'Hugo',
  'Ines',
  'Jasper',
  'Keziah',
  'Leon',
  'Mira',
  'Nico',
];

const LAST = [
  'Albright',
  'Brennan',
  'Castell',
  'Dunmore',
  'Eriksen',
  'Fairweather',
  'Galloway',
  'Hartigan',
  'Ivers',
  'Jarvik',
  'Kowalczyk',
  'Lindqvist',
  'Moreau',
  'Nakamura',
  'Okafor',
  'Pellegrini',
  'Quarrie',
  'Rasmussen',
  'Sato',
  'Thorne',
  'Underhill',
  'Varga',
  'Whitlock',
  'Yilmaz',
  'Zielinski',
  'Abernathy',
  'Beaumont',
  'Calloway',
  'Delacroix',
  'Esposito',
];

/** Domains a generated contact may use. All reserved. */
export const CONTACT_DOMAINS: readonly string[] = [
  'example.com',
  'example.org',
  'example.net',
  'mail.example',
  'post.example',
  'inbox.test',
];

const ZONES = [-480, -300, -240, 0, 0, 60, 60, 120, 330, 540];

export function slug(s: string): string {
  return s
    .normalize('NFKD')
    .replace(/[̀-ͯ]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '.')
    .replace(/^\.+|\.+$/g, '');
}

/** A random fictional person on a reserved domain. */
export function fakePerson(rng: Random, domain?: string): Person {
  const first = rng.pick(FIRST);
  const last = rng.pick(LAST);
  const d = domain ?? rng.pick(CONTACT_DOMAINS);
  const local = rng.pick([
    `${first}.${last}`,
    `${first}`,
    `${first[0]}${last}`,
    `${first}${rng.int(1, 99)}`,
  ]);
  return { name: `${first} ${last}`, address: `${slug(local)}@${d}`, tz: rng.pick(ZONES) };
}

/** Builds a person from fixed values (demo copy). */
export function person(name: string, address: string, tz = 0): Person {
  return { name, address, tz };
}

/** EmailAddress without the zone. */
export function addr(p: EmailAddress): EmailAddress {
  return { name: p.name, address: p.address };
}
