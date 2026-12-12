/**
 * Validation for the host configuration: the exact HTTPS origins the owner
 * approves and the WebAuthn relying-party ID. Mirrors what the server must
 * enforce; the server stays the authority.
 */
import { isIpAddressHost } from './webauthn';

export const MAX_ORIGINS = 8;

export type OriginCheck = { ok: true; origin: string } | { ok: false; error: string };

const LOOPBACK = new Set(['localhost', '127.0.0.1', '[::1]', '::1']);

/** Accepts `https://host[:port]` only and returns its canonical origin. */
export function checkOrigin(input: string): OriginCheck {
  const raw = input.trim();
  if (!raw) return { ok: false, error: 'Enter an address such as https://mail.example.com.' };
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return {
      ok: false,
      error: raw.includes('://')
        ? 'That isn’t a valid web address.'
        : 'Include https:// at the start, for example https://mail.example.com.',
    };
  }
  if (url.protocol === 'http:')
    return {
      ok: false,
      error:
        'Only https:// addresses can be added. Put HTTPS in front of the server first (see the guide below).',
    };
  if (url.protocol !== 'https:')
    return { ok: false, error: 'Only https:// addresses can be added.' };
  if (url.username || url.password)
    return { ok: false, error: 'Leave out user names and passwords.' };
  if ((url.pathname !== '/' && url.pathname !== '') || url.search || url.hash)
    return {
      ok: false,
      error: `Use just the origin, without a path: ${url.origin}`,
    };
  if (LOOPBACK.has(url.hostname))
    return {
      ok: false,
      error: 'This computer’s own address is always allowed; there’s no need to add it.',
    };
  if (!url.hostname.includes('.') && !isIpAddressHost(url.hostname))
    return { ok: false, error: 'Use the full host name, for example offtray.tailnet-name.ts.net.' };
  return { ok: true, origin: url.origin };
}

/** Checks a new origin against an existing list (duplicates, limit). */
export function checkNewOrigin(input: string, existing: readonly string[]): OriginCheck {
  const c = checkOrigin(input);
  if (!c.ok) return c;
  if (existing.includes(c.origin)) return { ok: false, error: 'That address is already listed.' };
  if (existing.length >= MAX_ORIGINS)
    return { ok: false, error: `At most ${MAX_ORIGINS} addresses can be registered.` };
  return c;
}

/**
 * Whether `rpId` can serve every origin: WebAuthn requires the relying-party
 * ID to equal each origin's host or be a parent domain of it, and passkeys
 * cannot be bound to IP addresses.
 */
export function checkRelyingPartyId(
  rpId: string,
  origins: readonly string[],
): { ok: true } | { ok: false; error: string } {
  const id = rpId.trim().toLowerCase();
  if (!id) return { ok: false, error: 'Enter a domain name.' };
  if (id.includes('/') || id.includes(':'))
    return { ok: false, error: 'Use a bare domain name, without https:// or a port.' };
  if (isIpAddressHost(id)) return { ok: false, error: 'Passkeys can’t use an IP address.' };
  if (!/^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$/.test(id))
    return { ok: false, error: 'That isn’t a valid domain name.' };
  for (const o of origins) {
    let host: string;
    try {
      host = new URL(o).hostname;
    } catch {
      continue;
    }
    if (host !== id && !host.endsWith(`.${id}`))
      return { ok: false, error: `${host} isn’t ${id} or a subdomain of it.` };
  }
  return { ok: true };
}

/** A reasonable relying-party ID for a set of origins: the single host, or null to let the owner choose. */
export function suggestRelyingPartyId(origins: readonly string[]): string | null {
  const hosts = origins
    .map((o) => {
      try {
        return new URL(o).hostname;
      } catch {
        return '';
      }
    })
    .filter(Boolean);
  if (hosts.length === 0) return null;
  if (hosts.length === 1) return hosts[0] ?? null;
  // Longest common dot-suffix with at least two labels.
  const split = hosts.map((h) => h.split('.').reverse());
  const common: string[] = [];
  for (let i = 0; ; i += 1) {
    const label = split[0]?.[i];
    if (!label || split.some((s) => s[i] !== label)) break;
    common.push(label);
  }
  return common.length >= 2 ? common.reverse().join('.') : null;
}

export function isLoopbackHost(hostname: string): boolean {
  return LOOPBACK.has(hostname);
}

/** True for an absolute URL whose host is a loopback name or address. */
export function isLoopbackUrl(u: string): boolean {
  try {
    return isLoopbackHost(new URL(u).hostname);
  } catch {
    return false;
  }
}
