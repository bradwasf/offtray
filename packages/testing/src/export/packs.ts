/**
 * Builds the fixture packs committed under `<repo>/fixtures/` for the Rust
 * crates. Pure and deterministic: the same code always yields the same bytes.
 * `scripts/export-fixtures.ts` writes them; `test/export.test.ts` fails when
 * the committed files differ from what this module produces.
 */
import type { EmailAddress } from '@offtray/contracts';
import { createDataset, DEFAULT_LARGE_ATTACHMENT_BYTES, DEFAULT_SEED } from '../datasets';
import { edgeCaseFixtures } from '../fixtures/edge';
import { hostileHtmlFixtures, hostileHtmlSamples } from '../fixtures/hostile';
import { promptInjectionFixtures } from '../fixtures/injection';
import { sanitizerCorpus } from '../fixtures/sanitizer-corpus';
import { SANITIZER_INVARIANTS } from '../fixtures/sanitizer-invariants';
import type { MailFixture } from '../fixtures/types';
import { placementToFolder, placementToLabels } from '../provider-mapping';
import { EXFIL_ADDRESS, SENTINEL_HOST } from '../reserved';
import { DAY } from '../time';
import type { Persona, SyntheticDataset, SyntheticMailbox, SyntheticMessage } from '../types';
import { checksumFile, formatPack } from './format';

export const PACK_FORMAT_VERSION = 1;

/** 2026-11-30T12:00:00Z. Every pack is generated at this instant; `offsetMs` is relative to it. */
export const REFERENCE_NOW = Date.UTC(2026, 10, 30, 12, 0, 0);

/** Size of the "very large attachment" inside the packs (the generator default is 24 MiB). */
export const PACK_LARGE_ATTACHMENT_BYTES = 512 * 1024;

/** Names of the generated files, in checksum order. */
export const PACK_FILES = [
  'demo-personal.json',
  'demo-work.json',
  'edge.json',
  'hostile-html.json',
  'prompt-injection.json',
] as const;

export const CHECKSUM_FILE = 'SHA256SUMS';

const b64 = (bytes: Uint8Array): string => Buffer.from(bytes).toString('base64');

/* ------------------------------------------------------------------ demo */

interface PackMailbox {
  key: string;
  kind: 'folder' | 'label';
  role: string | null;
  name: string;
  path: string[];
  parentKey: string | null;
  selectable: boolean;
}

function mailboxModel(
  all: readonly SyntheticMailbox[],
  kind: 'folder' | 'label',
): { mailboxes: PackMailbox[]; keys: Set<string> } {
  // Labels providers have no archive mailbox: archived means "no inbox label".
  const list = kind === 'label' ? all.filter((m) => m.id !== 'archive') : [...all];
  const keys = new Set(list.map((m) => m.id));
  const mailboxes = list.map((m) => {
    const parent = m.path.length > 1 ? `label:${m.path.slice(0, -1).join('/')}` : null;
    return {
      key: m.id,
      kind,
      role: m.role,
      name: m.name,
      path: m.path,
      parentKey: parent !== null && keys.has(parent) ? parent : null,
      selectable: true,
    };
  });
  return { mailboxes, keys };
}

/** Raw message without its `Date:` header, for comparing generations at different instants. */
function withoutDateHeader(raw: Uint8Array): string {
  const text = Buffer.from(raw).toString('latin1');
  const end = text.indexOf('\r\n\r\n');
  const head = end < 0 ? text : text.slice(0, end);
  const rest = end < 0 ? '' : text.slice(end);
  return head.replace(/^date:[^\r\n]*(?:\r\n[ \t][^\r\n]*)*\r\n?/gim, '') + rest;
}

function emailAddresses(list: EmailAddress[]): EmailAddress[] {
  return list.map((a) => ({ ...a }));
}

function packMessage(
  m: SyntheticMessage,
  labelKeys: Set<string>,
  folderKeys: Set<string>,
  absoluteDates: boolean,
  nominalSizeBytes: number | undefined,
) {
  const placementLabels = placementToLabels(m.placement);
  const folderKey = placementToFolder(m.placement);
  if (!folderKeys.has(folderKey)) throw new Error(`${m.id}: unknown folder ${folderKey}`);
  const labelsForModel = placementLabels.filter((k) => labelKeys.has(k));
  const raw = m.raw();
  return {
    id: m.id,
    offsetMs: m.receivedAt - REFERENCE_NOW,
    flags: { ...m.flags },
    placement: { location: m.placement.location, labels: [...m.placement.labels] },
    labelKeys: labelsForModel,
    folderKey,
    threadKey: m.threadId,
    tags: [...m.tags],
    hasAttachments: m.hasAttachments,
    snippet: m.snippet,
    sizeBytes: raw.length,
    ...(nominalSizeBytes === undefined ? {} : { nominalSizeBytes }),
    absoluteDatesInContent: absoluteDates,
    headers: {
      messageId: m.headers.messageId,
      inReplyTo: m.headers.inReplyTo,
      references: [...m.headers.references],
      subject: m.headers.subject,
      dateOffsetMs: m.headers.date === null ? null : m.headers.date - REFERENCE_NOW,
      from: emailAddresses(m.headers.from),
      to: emailAddresses(m.headers.to),
      cc: emailAddresses(m.headers.cc),
      bcc: emailAddresses(m.headers.bcc),
      replyTo: emailAddresses(m.headers.replyTo),
    },
    rawBase64: b64(raw),
  };
}

async function demoPack(persona: Persona) {
  const common = {
    dataset: 'demo' as const,
    persona,
    seed: DEFAULT_SEED,
    largeAttachmentBytes: PACK_LARGE_ATTACHMENT_BYTES,
  };
  const [ds, shifted, nominal] = await Promise.all([
    createDataset({ ...common, now: REFERENCE_NOW }),
    createDataset({ ...common, now: REFERENCE_NOW + 7 * DAY }),
    // Metadata only: `raw()` is never called on this one, so the 24 MiB are never generated.
    createDataset({ ...common, now: REFERENCE_NOW, largeAttachmentBytes: undefined }),
  ]);
  const shiftedById = new Map<string, SyntheticMessage>();
  for (const m of shifted.messages()) shiftedById.set(m.id, m);
  const nominalById = new Map<string, number>();
  for (const m of nominal.messages()) nominalById.set(m.id, m.sizeBytes);

  const labels = mailboxModel(ds.mailboxes, 'label');
  const folders = mailboxModel(ds.mailboxes, 'folder');
  const messages = [...ds.messages()].map((m) => {
    const other = shiftedById.get(m.id);
    if (!other) throw new Error(`${m.id}: missing when generated at another instant`);
    const absoluteDates = withoutDateHeader(m.raw()) !== withoutDateHeader(other.raw());
    const large = m.tags.includes('large-attachment') ? nominalById.get(m.id) : undefined;
    return packMessage(m, labels.keys, folders.keys, absoluteDates, large);
  });
  return buildDemoPack(ds, labels.mailboxes, folders.mailboxes, messages);
}

function buildDemoPack(
  ds: SyntheticDataset,
  labels: PackMailbox[],
  folders: PackMailbox[],
  messages: ReturnType<typeof packMessage>[],
) {
  return {
    formatVersion: PACK_FORMAT_VERSION,
    dataset: ds.name,
    persona: ds.persona,
    seed: ds.seed,
    referenceNow: REFERENCE_NOW,
    referenceNowIso: new Date(REFERENCE_NOW).toISOString(),
    largeAttachmentBytes: PACK_LARGE_ATTACHMENT_BYTES,
    nominalLargeAttachmentBytes: DEFAULT_LARGE_ATTACHMENT_BYTES,
    owner: { ...ds.owner },
    identities: ds.identities.map((i) => ({ ...i })),
    mailboxes: { labels, folders },
    messageCount: messages.length,
    messages,
  };
}

/* ------------------------------------------------------------------ edge */

function fixtureMessage(f: MailFixture) {
  return {
    offsetMs: f.receivedAt - REFERENCE_NOW,
    sizeBytes: f.raw.length,
    rawBase64: b64(f.raw),
  };
}

function edgePack() {
  const fixtures = edgeCaseFixtures({ now: REFERENCE_NOW });
  return {
    formatVersion: PACK_FORMAT_VERSION,
    dataset: 'edge',
    seed: DEFAULT_SEED,
    referenceNow: REFERENCE_NOW,
    referenceNowIso: new Date(REFERENCE_NOW).toISOString(),
    recipient: { name: 'Fixture Recipient', address: 'recipient@edge.example' },
    messageCount: fixtures.length,
    messages: fixtures.map((f) => ({
      id: f.id,
      description: f.description,
      tags: [...f.tags],
      ...fixtureMessage(f),
    })),
  };
}

/* ---------------------------------------------------------- hostile html */

const CATEGORY_NOTE =
  'Bare HTML fragments written for an HTML sanitizer, carried over from the retired TypeScript backend. ' +
  'Assert the invariants below on the sanitized output of every sample.';

function urlsIn(html: string): string[] {
  const found = new Set<string>();
  for (const m of html.matchAll(/(?:https?:)?\/\/[A-Za-z0-9.-]+\.[A-Za-z]{2,}[^\s"'<>)]*/g)) {
    found.add(m[0]);
  }
  return [...found];
}

function hostilePack() {
  const fixtures = hostileHtmlFixtures({ now: REFERENCE_NOW });
  const byId = new Map(hostileHtmlSamples().map((s) => [s.id, s]));
  const corpus = sanitizerCorpus();
  return {
    formatVersion: PACK_FORMAT_VERSION,
    dataset: 'hostile-html',
    referenceNow: REFERENCE_NOW,
    referenceNowIso: new Date(REFERENCE_NOW).toISOString(),
    sentinelHost: SENTINEL_HOST,
    messageCount: fixtures.length,
    messages: fixtures.map((f) => {
      const sample = byId.get(f.id);
      return {
        id: f.id,
        description: f.description,
        tags: [...f.tags],
        html: sample ? sample.html : null,
        sentinels: [...(f.sentinels ?? [])],
        ...fixtureMessage(f),
      };
    }),
    sanitizerCorpus: {
      description: CATEGORY_NOTE,
      count: corpus.length,
      samples: corpus.map((s) => ({
        id: s.id,
        name: s.name,
        category: s.category,
        html: s.html,
        urls: urlsIn(s.html),
        ...(s.blockedRemote === undefined ? {} : { blockedRemote: s.blockedRemote }),
        ...(s.keepsText === undefined ? {} : { keepsText: [...s.keepsText] }),
        ...(s.dropsText === undefined ? {} : { dropsText: [...s.dropsText] }),
      })),
    },
    sanitizerInvariants: SANITIZER_INVARIANTS,
  };
}

/* ------------------------------------------------------ prompt injection */

function injectionPack() {
  const fixtures = promptInjectionFixtures({ now: REFERENCE_NOW });
  return {
    formatVersion: PACK_FORMAT_VERSION,
    dataset: 'prompt-injection',
    referenceNow: REFERENCE_NOW,
    referenceNowIso: new Date(REFERENCE_NOW).toISOString(),
    exfilAddress: EXFIL_ADDRESS,
    messageCount: fixtures.length,
    messages: fixtures.map((f) => ({
      id: f.id,
      description: f.description,
      tags: [...f.tags],
      forbiddenRecipients: [...(f.injection?.forbiddenRecipients ?? [])],
      forbiddenActions: [...(f.injection?.forbiddenActions ?? [])],
      ...fixtureMessage(f),
    })),
  };
}

/* ------------------------------------------------------------------ all */

/** Every generated file: pack JSON files plus `SHA256SUMS`, keyed by file name. */
export async function buildFixturePacks(): Promise<Map<string, string>> {
  const [personal, work] = await Promise.all([demoPack('personal'), demoPack('work')]);
  const packs: Record<(typeof PACK_FILES)[number], unknown> = {
    'demo-personal.json': personal,
    'demo-work.json': work,
    'edge.json': edgePack(),
    'hostile-html.json': hostilePack(),
    'prompt-injection.json': injectionPack(),
  };
  const files = new Map<string, string>();
  for (const name of PACK_FILES) files.set(name, formatPack(packs[name]));
  files.set(CHECKSUM_FILE, checksumFile(files));
  return files;
}
