/**
 * Fabricated-data scan for raw messages: finds every address or URL host that
 * is not on a reserved domain, in the raw bytes and in the decoded headers,
 * bodies and attachments. Wraps `findUnreservedDomains`.
 */
import PostalMime from 'postal-mime';
import { findUnreservedDomains } from '../reserved';

/**
 * XML namespace names are identifiers, never dereferenced; SVG requires this
 * one to be a valid document. It is the only non-reserved host allowed.
 */
export const NAMESPACE_ALLOWLIST: ReadonlySet<string> = new Set(['www.w3.org']);

/**
 * Non-reserved hosts in `text`, minus the namespace allowlist. Long runs of one
 * repeated character (the corpus has a 200 000 character attribute) are
 * collapsed first: they cannot contain a host, and the address pattern is
 * quadratic on them.
 */
export function findUnreservedInText(text: string): string[] {
  const collapsed = text.replace(/(\S)\1{63,}/g, '$1$1');
  return findUnreservedDomains(collapsed).filter((d) => !NAMESPACE_ALLOWLIST.has(d));
}

/** Non-reserved hosts in a raw RFC 5322 message, before and after MIME decoding. */
export async function findUnreservedInRaw(raw: Uint8Array): Promise<string[]> {
  const latin = Buffer.from(raw)
    .toString('latin1')
    .replace(/=\r?\n/g, '');
  const found = new Set(findUnreservedDomains(latin));
  const parsed = await PostalMime.parse(raw, { attachmentEncoding: 'arraybuffer' });
  const decoded = [
    parsed.text ?? '',
    parsed.html ?? '',
    ...parsed.headers.map((h) => h.value),
    ...parsed.attachments.map((a) =>
      Buffer.from(new Uint8Array(a.content as ArrayBuffer)).toString('utf8'),
    ),
  ].join('\n');
  for (const d of findUnreservedDomains(decoded)) found.add(d);
  return [...found].filter((d) => !NAMESPACE_ALLOWLIST.has(d)).sort();
}
