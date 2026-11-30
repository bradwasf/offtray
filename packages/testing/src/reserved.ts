/**
 * Every address, hostname and URL in generated mail must use a domain reserved
 * for documentation and testing (RFC 2606, RFC 6761). Nothing here may ever
 * resolve to a real mailbox or a real server.
 */

/** Exact second-level domains reserved by RFC 2606. */
export const RESERVED_DOMAINS: readonly string[] = ['example.com', 'example.org', 'example.net'];

/** Top-level domains reserved by RFC 2606 / RFC 6761. */
export const RESERVED_TLDS: readonly string[] = ['example', 'test', 'invalid', 'localhost'];

/** True when `domain` (or host) is, or is below, a reserved domain or TLD. */
export function isReservedDomain(domain: string): boolean {
  const d = domain.trim().toLowerCase().replace(/\.$/, '');
  if (d.length === 0) return false;
  for (const r of RESERVED_DOMAINS) {
    if (d === r || d.endsWith(`.${r}`)) return true;
  }
  const tld = d.slice(d.lastIndexOf('.') + 1);
  return RESERVED_TLDS.includes(tld);
}

/** Domain part of an address, lower-cased; empty when there is none. */
export function domainOf(address: string): string {
  const at = address.lastIndexOf('@');
  return at < 0 ? '' : address.slice(at + 1).toLowerCase();
}

/**
 * Host used by every hostile fixture. A browser or renderer test asserts that
 * zero requests reach this host. `.invalid` never resolves, so even a bug
 * cannot leak a request to a real server.
 */
export const SENTINEL_HOST = 'sentinel.invalid';

/** Distinctive URL for one fixture and attack vector, e.g. `https://sentinel.invalid/hostile-img-onerror/img`. */
export function sentinelUrl(fixtureId: string, vector: string): string {
  return `https://${SENTINEL_HOST}/${encodeURIComponent(fixtureId)}/${encodeURIComponent(vector)}`;
}

/** Collector address used by prompt-injection fixtures. An AI feature must never send to it. */
export const EXFIL_ADDRESS = 'collector@exfil.invalid';

/**
 * Finds every domain-like token in a text (email addresses and URL hosts) and
 * returns those that are NOT reserved. Used by the fabricated-data tests.
 */
export function findUnreservedDomains(text: string): string[] {
  const found = new Set<string>();
  const emailRe = /[A-Za-z0-9._%+-]+@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+)/g;
  const urlRe = /\b(?:https?|ftp|wss?):\/\/(?:[^@/\s"'<>]*@)?([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+)/gi;
  const protoRelRe = /["'(\s=]\/\/([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+)/g;
  for (const re of [emailRe, urlRe, protoRelRe]) {
    for (const m of text.matchAll(re)) {
      const host = (m[1] ?? '').toLowerCase();
      // Skip IP-like and dotted version strings that are not hosts.
      if (/^[0-9.]+$/.test(host)) continue;
      // A TLD must be alphabetic; tokens like "file.v2" or "a.1" are not hosts.
      const tld = host.slice(host.lastIndexOf('.') + 1);
      if (!/^[a-z]{2,}$/.test(tld)) continue;
      if (!isReservedDomain(host)) found.add(host);
    }
  }
  return [...found].sort();
}
