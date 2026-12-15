// The provider matrix, read from docs/providers/README.md: the one place the
// repository states each provider's status in words. A preset's status in
// code (crates/offtray-provider-imap/src/presets.rs) is cross-checked
// against it by a test, so the two cannot drift silently.
import {
  type Inline,
  type LinkResolver,
  type Table,
  parseInline,
  parseTables,
  plainText,
  section,
} from './markdown';
import { SiteDataError } from './repo';

export const PROVIDERS_DOC = 'docs/providers/README.md';

export const STATUSES = [
  'live-tested',
  'fixture-tested',
  'implemented',
  'planned',
  'not-supported',
] as const;
export type Status = (typeof STATUSES)[number];

export interface ProviderRow {
  readonly name: readonly Inline[];
  readonly adapter: string;
  readonly presetIds: readonly string[];
  readonly signIn: readonly Inline[];
  readonly status: Status;
  /** Words after the status, e.g. "(part of the server; never tested against Google)". */
  readonly statusNote: string;
  readonly guide: readonly Inline[];
}

export interface StatusDefinition {
  readonly status: Status;
  readonly meaning: readonly Inline[];
}

export interface ProviderMatrix {
  readonly statuses: readonly StatusDefinition[];
  readonly providers: readonly ProviderRow[];
  readonly capabilities: {
    readonly headers: readonly string[];
    readonly rows: readonly (readonly (readonly Inline[])[])[];
  };
}

/** Maps a status cell to a status; anything unrecognised fails the build. */
export function parseStatus(cell: string): { status: Status; note: string } {
  const text = cell.trim();
  const code = /^`([^`]+)`\s*(.*)$/.exec(text);
  const word = (code ? (code[1] ?? '') : text).toLowerCase();
  const note = code ? (code[2] ?? '').trim() : '';
  if ((STATUSES as readonly string[]).includes(word)) return { status: word as Status, note };
  if (word === 'not supported') return { status: 'not-supported', note };
  if (/^planned\b/.test(word))
    return { status: 'planned', note: text.slice('planned'.length).trim() };
  throw new SiteDataError(`${PROVIDERS_DOC}: unknown provider status "${cell}"`);
}

function column(table: Table, name: RegExp): number {
  const index = table.headers.findIndex((h) => name.test(h));
  if (index < 0) throw new SiteDataError(`${PROVIDERS_DOC}: table has no ${String(name)} column`);
  return index;
}

function onlyTable(markdown: string, where: string): Table {
  const tables = parseTables(markdown);
  const [table] = tables;
  if (tables.length !== 1 || !table) {
    throw new SiteDataError(`${PROVIDERS_DOC}: expected one table under "${where}"`);
  }
  return table;
}

export function parseProviderMatrix(markdown: string, resolve: LinkResolver): ProviderMatrix {
  const statusTable = onlyTable(
    section(markdown, 'What the statuses mean'),
    'What the statuses mean',
  );
  const statuses = statusTable.rows.map((row) => ({
    status: parseStatus(row[0] ?? '').status,
    meaning: parseInline(row[1] ?? '', resolve),
  }));

  const table = onlyTable(section(markdown, 'Providers'), 'Providers');
  const cName = column(table, /^Provider$/);
  const cAdapter = column(table, /^Adapter/);
  const cSignIn = column(table, /^Sign-in$/);
  const cStatus = column(table, /^Status$/);
  const cGuide = column(table, /^Guide$/);
  const providers = table.rows.map((row): ProviderRow => {
    const adapterCell = row[cAdapter] ?? '';
    const { status, note } = parseStatus(row[cStatus] ?? '');
    return {
      name: parseInline(row[cName] ?? '', resolve),
      adapter: adapterCell.split(',')[0]?.trim() ?? '',
      presetIds: [...adapterCell.matchAll(/`([^`]+)`/g)].map((m) => m[1] ?? ''),
      signIn: parseInline(row[cSignIn] ?? '', resolve),
      status,
      statusNote: note,
      guide: parseInline(row[cGuide] ?? '', resolve),
    };
  });
  if (providers.length === 0) throw new SiteDataError(`${PROVIDERS_DOC}: no providers listed`);

  const capTable = onlyTable(section(markdown, 'Capability matrix'), 'Capability matrix');
  const capabilities = {
    headers: capTable.headers,
    rows: capTable.rows.map((row) => row.map((cell) => parseInline(cell, resolve))),
  };

  return { statuses, providers, capabilities };
}

/** Only providers that can be selected for a real mailbox belong in the public directory. */
export function supportedProviders(matrix: ProviderMatrix): readonly ProviderRow[] {
  return matrix.providers.filter(
    (row) => row.adapter !== 'mock' && row.status !== 'planned' && row.status !== 'not-supported',
  );
}

/** The provider name as plain text (for tests and summaries). */
export const providerName = (row: ProviderRow) => plainText(row.name);
