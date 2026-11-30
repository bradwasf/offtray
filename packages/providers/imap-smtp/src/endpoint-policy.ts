/**
 * Endpoint policy and SSRF defence. Runs before any connection is opened.
 *
 * - Ports: IMAP 993 (implicit TLS) or 143 (STARTTLS); SMTP 465 (implicit TLS)
 *   or 587 (STARTTLS). Port 25 is never allowed.
 * - Hosts: DNS names only by default. IP literals in any spelling are
 *   rejected; non-canonical IPv4 spellings (decimal, hex, octal, shorthand)
 *   are rejected even with `allowPrivateNetwork`.
 * - Addresses: the name is resolved once and EVERY returned address must be
 *   public. The connection then goes to a validated address while TLS is
 *   verified against the original name, so DNS rebinding between check and
 *   connect cannot redirect it.
 * - `allowPrivateNetwork` (explicit owner approval) lifts the private-address
 *   rule only. Unspecified, multicast, broadcast and cloud metadata addresses
 *   stay blocked, and TLS requirements never change.
 */
import { lookup } from 'node:dns/promises';
import net from 'node:net';
import { domainToASCII } from 'node:url';
import {
  ProviderError,
  ServerEndpoint,
  type ServerEndpoint as ServerEndpointType,
} from '@shm/contracts';

export type EndpointRole = 'imap' | 'smtp';

export interface ResolvedAddress {
  address: string;
  family: 4 | 6;
}

/** Resolves a hostname to all of its addresses. Injected in tests. */
export type HostResolver = (hostname: string) => Promise<ResolvedAddress[]>;

export interface EndpointPolicyOptions {
  allowPrivateNetwork: boolean;
  resolver?: HostResolver;
  /**
   * Allow ports other than the standard mail ports (port 25 stays forbidden).
   * A runtime option for tests and explicitly configured private servers;
   * never derived from provider presets.
   */
  allowNonStandardPorts?: boolean;
}

export interface ValidatedEndpoint {
  /** Normalized configured name (lower-case ASCII, no trailing dot), or the canonical IP literal. */
  host: string;
  port: number;
  security: ServerEndpointType['security'];
  /** The validated address to connect to. */
  address: string;
  family: 4 | 6;
}

export type AddressClass =
  | 'public'
  | 'loopback'
  | 'private'
  | 'link-local'
  | 'unique-local'
  | 'shared'
  | 'multicast'
  | 'unspecified'
  | 'broadcast'
  | 'reserved'
  | 'documentation'
  | 'metadata';

const STANDARD_PORTS: Record<EndpointRole, Record<number, ServerEndpointType['security']>> = {
  imap: { 993: 'tls', 143: 'starttls' },
  smtp: { 465: 'tls', 587: 'starttls' },
};

/** Classes `allowPrivateNetwork` may unlock. Everything else non-public stays blocked. */
const PRIVATE_CLASSES = new Set<AddressClass>([
  'loopback',
  'private',
  'link-local',
  'unique-local',
  'shared',
]);

function policyError(message: string, diagnostic: string): ProviderError {
  return new ProviderError('permanent', message, { diagnostic: `policy:${diagnostic}` });
}

/* ------------------------------------------------------------------ IPv4 */

function ipv4ToInt(ip: string): number {
  const parts = ip.split('.').map(Number);
  return (
    (((parts[0] ?? 0) << 24) |
      ((parts[1] ?? 0) << 16) |
      ((parts[2] ?? 0) << 8) |
      (parts[3] ?? 0)) >>>
    0
  );
}

function inV4(ip: number, cidr: string): boolean {
  const [base = '0.0.0.0', bitsText = '32'] = cidr.split('/');
  const bits = Number(bitsText);
  const mask = bits === 0 ? 0 : (0xffffffff << (32 - bits)) >>> 0;
  return (ip & mask) === (ipv4ToInt(base) & mask);
}

const V4_RULES: Array<[string, AddressClass]> = [
  ['169.254.169.254/32', 'metadata'], // AWS, GCP, Azure, OpenStack, ... instance metadata
  ['100.100.100.200/32', 'metadata'], // Alibaba Cloud metadata
  ['168.63.129.16/32', 'metadata'], // Azure wire server
  ['192.0.0.192/32', 'metadata'], // Oracle Cloud metadata
  ['0.0.0.0/8', 'unspecified'],
  ['10.0.0.0/8', 'private'],
  ['100.64.0.0/10', 'shared'], // CGNAT
  ['127.0.0.0/8', 'loopback'],
  ['169.254.0.0/16', 'link-local'],
  ['172.16.0.0/12', 'private'],
  ['192.0.0.0/24', 'reserved'],
  ['192.0.2.0/24', 'documentation'],
  ['192.88.99.0/24', 'reserved'],
  ['192.168.0.0/16', 'private'],
  ['198.18.0.0/15', 'reserved'],
  ['198.51.100.0/24', 'documentation'],
  ['203.0.113.0/24', 'documentation'],
  ['224.0.0.0/4', 'multicast'],
  ['255.255.255.255/32', 'broadcast'],
  ['240.0.0.0/4', 'reserved'],
];

function classifyV4(ip: string): AddressClass {
  const value = ipv4ToInt(ip);
  for (const [cidr, cls] of V4_RULES) {
    if (inV4(value, cidr)) {
      return cls;
    }
  }
  return 'public';
}

/* ------------------------------------------------------------------ IPv6 */

/** Expands an IPv6 address (zone id stripped) into eight 16-bit groups. */
export function expandIPv6(input: string): number[] {
  let ip = input.split('%')[0] ?? '';
  const groups: number[] = [];
  // dotted-quad tail
  const tail = /(\d+\.\d+\.\d+\.\d+)$/.exec(ip);
  if (tail?.[1]) {
    const v4 = ipv4ToInt(tail[1]);
    ip =
      ip.slice(0, -tail[1].length) +
      ((v4 >>> 16) & 0xffff).toString(16) +
      ':' +
      (v4 & 0xffff).toString(16);
  }
  const [head = '', rest] = ip.split('::');
  const headParts = head ? head.split(':') : [];
  const restParts = rest !== undefined && rest !== '' ? rest.split(':') : [];
  const missing = 8 - headParts.length - restParts.length;
  for (const p of headParts) {
    groups.push(parseInt(p, 16));
  }
  if (rest !== undefined) {
    for (let i = 0; i < missing; i++) {
      groups.push(0);
    }
  }
  for (const p of restParts) {
    groups.push(parseInt(p, 16));
  }
  return groups;
}

function inV6(groups: number[], prefix: number[], bits: number): boolean {
  let remaining = bits;
  for (let i = 0; i < 8 && remaining > 0; i++) {
    const take = Math.min(16, remaining);
    const mask = take === 16 ? 0xffff : (0xffff << (16 - take)) & 0xffff;
    if (((groups[i] ?? 0) & mask) !== ((prefix[i] ?? 0) & mask)) {
      return false;
    }
    remaining -= take;
  }
  return true;
}

function embeddedV4(groups: number[], offset: number): string {
  const hi = groups[offset] ?? 0;
  const lo = groups[offset + 1] ?? 0;
  return `${hi >>> 8}.${hi & 0xff}.${lo >>> 8}.${lo & 0xff}`;
}

function classifyV6(ip: string): AddressClass {
  const g = expandIPv6(ip);
  if (g.length !== 8 || g.some((x) => Number.isNaN(x))) {
    return 'reserved';
  }
  if (g.every((x) => x === 0)) {
    return 'unspecified';
  }
  if (g.slice(0, 7).every((x) => x === 0) && g[7] === 1) {
    return 'loopback';
  }
  // IPv4-mapped ::ffff:0:0/96 and IPv4-compatible ::/96 (deprecated): judge the embedded IPv4
  if (inV6(g, [0, 0, 0, 0, 0, 0xffff], 96) || inV6(g, [0, 0, 0, 0, 0, 0], 96)) {
    return classifyV4(embeddedV4(g, 6));
  }
  // NAT64 well-known prefix 64:ff9b::/96 and local-use 64:ff9b:1::/48
  if (inV6(g, [0x64, 0xff9b, 0, 0, 0, 0], 96)) {
    return classifyV4(embeddedV4(g, 6));
  }
  if (inV6(g, [0x64, 0xff9b, 1], 48)) {
    return 'reserved';
  }
  // 6to4 2002::/16 embeds an IPv4 address
  if (inV6(g, [0x2002], 16)) {
    return classifyV4(embeddedV4(g, 1));
  }
  if (inV6(g, [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254], 128)) {
    return 'metadata'; // AWS IMDS over IPv6
  }
  if (inV6(g, [0xfe80], 10)) {
    return 'link-local';
  }
  if (inV6(g, [0xfec0], 10)) {
    return 'private'; // deprecated site-local
  }
  if (inV6(g, [0xfc00], 7)) {
    return 'unique-local';
  }
  if (inV6(g, [0xff00], 8)) {
    return 'multicast';
  }
  if (inV6(g, [0x2001, 0x0db8], 32) || inV6(g, [0x3fff], 20)) {
    return 'documentation';
  }
  if (inV6(g, [0x0100], 64)) {
    return 'reserved'; // discard-only
  }
  if (inV6(g, [0x2001, 0], 32)) {
    return 'reserved'; // Teredo embeds an obfuscated client address
  }
  if (inV6(g, [0x2001], 23)) {
    return 'reserved'; // IETF protocol assignments
  }
  return 'public';
}

/** Classifies a canonical IPv4 or IPv6 address. */
export function classifyAddress(ip: string): AddressClass {
  const family = net.isIP(ip);
  if (family === 4) {
    return classifyV4(ip);
  }
  if (family === 6) {
    return classifyV6(ip);
  }
  return 'reserved';
}

/** True when `allowPrivateNetwork` permits connecting to an address of this class. */
export function isAddressAllowed(cls: AddressClass, allowPrivateNetwork: boolean): boolean {
  if (cls === 'public') {
    return true;
  }
  return allowPrivateNetwork && PRIVATE_CLASSES.has(cls);
}

/* ------------------------------------------------------------- hostnames */

const LABEL = /^(?!-)[a-z0-9-]{1,63}(?<!-)$/;

/**
 * Normalizes the configured host. Returns the canonical IP for IP literals,
 * throws for anything that is neither a DNS name nor a canonical IP literal.
 */
export function normalizeHost(raw: string): { host: string; ipLiteral: boolean } {
  let host = raw.trim().toLowerCase();
  if (host.startsWith('[') && host.endsWith(']')) {
    host = host.slice(1, -1);
  }
  if (host.endsWith('.')) {
    host = host.slice(0, -1);
  }
  if (host.includes('%')) {
    throw policyError('Scoped IPv6 addresses are not allowed', 'zone-id');
  }
  if (net.isIP(host)) {
    return { host: host.includes(':') ? canonicalV6(host) : host, ipLiteral: true };
  }
  // The WHATWG host parser turns decimal, hex, octal and shorthand IPv4 spellings into
  // dotted quads; such spellings are obfuscation and always refused.
  let parsed: string;
  try {
    parsed = new URL(`http://${host}/`).hostname;
  } catch {
    throw policyError('The server name is not a valid host name', 'invalid-host');
  }
  if (net.isIP(parsed)) {
    throw policyError('Non-standard IP address spellings are not allowed', 'ip-encoding');
  }
  const ascii = domainToASCII(host);
  if (!ascii || ascii.length > 253) {
    throw policyError('The server name is not a valid host name', 'invalid-host');
  }
  const labels = ascii.split('.');
  if (labels.length < 2 || !labels.every((l) => LABEL.test(l))) {
    throw policyError('The server name is not a valid host name', 'invalid-host');
  }
  if (/^\d+$/.test(labels[labels.length - 1] ?? '')) {
    throw policyError('The server name is not a valid host name', 'numeric-tld');
  }
  if (ascii === 'localhost' || ascii.endsWith('.localhost')) {
    throw policyError('Local host names are not allowed', 'localhost');
  }
  return { host: ascii, ipLiteral: false };
}

function canonicalV6(ip: string): string {
  const groups = expandIPv6(ip);
  return groups.map((g) => g.toString(16)).join(':');
}

const defaultResolver: HostResolver = async (hostname) => {
  const results = await lookup(hostname, { all: true, verbatim: true });
  return results.map((r) => ({ address: r.address, family: r.family === 6 ? 6 : 4 }));
};

/* ----------------------------------------------------------------- policy */

/** Validates port and transport security for a role. */
export function checkPort(
  endpoint: ServerEndpointType,
  role: EndpointRole,
  allowNonStandardPorts: boolean,
): void {
  if (endpoint.port === 25) {
    throw policyError('Port 25 is not used for mail submission or access', 'port-25');
  }
  if (allowNonStandardPorts) {
    return;
  }
  const expected = STANDARD_PORTS[role][endpoint.port];
  if (expected === undefined) {
    throw policyError(`Port ${endpoint.port} is not a standard ${role.toUpperCase()} port`, 'port');
  }
  if (expected !== endpoint.security) {
    throw policyError(
      `Port ${endpoint.port} requires ${expected === 'tls' ? 'implicit TLS' : 'STARTTLS'}`,
      'port-security',
    );
  }
}

/**
 * Validates an endpoint and resolves it to one connectable address. Throws
 * ProviderError: `permanent` for policy violations and unknown hosts,
 * `transient` for temporary resolution failures.
 */
export async function resolveEndpoint(
  input: ServerEndpointType,
  role: EndpointRole,
  options: EndpointPolicyOptions,
): Promise<ValidatedEndpoint> {
  const parsed = ServerEndpoint.safeParse(input);
  if (!parsed.success) {
    throw policyError('The server settings are invalid', 'schema');
  }
  const endpoint = parsed.data;
  checkPort(endpoint, role, options.allowNonStandardPorts === true);
  const { host, ipLiteral } = normalizeHost(endpoint.host);

  let addresses: ResolvedAddress[];
  if (ipLiteral) {
    if (!options.allowPrivateNetwork) {
      throw policyError(
        'IP addresses are only allowed for an approved private server',
        'ip-literal',
      );
    }
    addresses = [{ address: host, family: host.includes(':') ? 6 : 4 }];
  } else {
    try {
      addresses = await (options.resolver ?? defaultResolver)(host);
    } catch (err) {
      const code = (err as { code?: unknown }).code;
      if (code === 'ENOTFOUND' || code === 'ENODATA') {
        throw new ProviderError('permanent', 'The server name could not be found', {
          diagnostic: 'dns:notfound',
        });
      }
      throw new ProviderError('transient', 'The server name could not be resolved', {
        diagnostic: `dns:${typeof code === 'string' ? code : 'error'}`,
      });
    }
  }
  if (addresses.length === 0) {
    throw new ProviderError('permanent', 'The server name could not be found', {
      diagnostic: 'dns:empty',
    });
  }
  const validated: ResolvedAddress[] = [];
  for (const entry of addresses) {
    const family = net.isIP(entry.address);
    if (family === 0) {
      throw policyError('The server name resolved to an invalid address', 'dns-invalid');
    }
    const address = family === 6 ? canonicalV6(entry.address) : entry.address;
    const cls = classifyAddress(address);
    if (!isAddressAllowed(cls, options.allowPrivateNetwork)) {
      // Every address must pass: one bad answer taints the whole name.
      throw policyError(
        cls === 'metadata' || cls === 'unspecified' || cls === 'multicast' || cls === 'broadcast'
          ? 'The server address is not allowed'
          : 'The server address is on a private or local network',
        `address-${cls}`,
      );
    }
    validated.push({ address, family: family === 6 ? 6 : 4 });
  }
  // Prefer IPv4: more reliably reachable from home networks.
  validated.sort((a, b) => a.family - b.family);
  const chosen = validated[0];
  if (!chosen) {
    throw policyError('No usable address', 'dns-empty');
  }
  return {
    host,
    port: endpoint.port,
    security: endpoint.security,
    address: chosen.address,
    family: chosen.family,
  };
}
