import type { Person } from '../people';
import type { Random } from '../random';
import type { SyntheticIdentity } from '../types';
import type { ConvScript } from './builder';

export interface PersonaDefinition {
  owner: Person;
  contacts: Readonly<Record<string, Person>>;
  /** User label / folder paths, parents before children (e.g. `House`, `House/Renovation`). */
  labels: string[];
  identities: SyntheticIdentity[];
  scripts(ctx: { now: number; rng: Random }): ConvScript[];
}
