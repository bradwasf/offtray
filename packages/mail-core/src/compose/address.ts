/**
 * Address parsing and validation for outgoing mail. Parsing uses nodemailer's
 * address parser; validation is deliberately stricter than RFC 5322 because
 * what we emit must be unambiguous to every receiving system.
 */
import { domainToASCII } from 'node:url';
import type { EmailAddress } from '@shm/contracts';
import addressparser from 'nodemailer/lib/addressparser';
import {
  BIDI_CONTROLS,
  CONTROL_CHARS,
  HEADER_INJECTION_CHARS,
  collapseWhitespace,
  hasControlChars,
} from '../util/text';

export type AddressField = 'from' | 'to' | 'cc' | 'bcc' | 'replyTo';

export type AddressIssueCode =
  'header_injection' | 'invalid_address' | 'non_ascii_local_part' | 'too_long' | 'invalid_name';

export interface AddressIssue {
  field: AddressField;
  index: number;
  code: AddressIssueCode;
}

export interface AddressWarning {
  field: AddressField;
  index: number;
  /** The display name contains an email address different from the real one. */
  code: 'display_name_contains_address';
}

const LOCAL_PART = /^[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+)*$/;
const LABEL = /^(?!-)[a-z0-9-]{1,63}(?<!-)$/;
const INJECTION = HEADER_INJECTION_CHARS;

/** Lowercased ASCII (punycode) form of a domain, or null when invalid. */
export function normalizeDomain(domain: string): string | null {
  if (domain.length === 0 || domain.length > 253 || domain.startsWith('[')) return null;
  const ascii = domainToASCII(domain).toLowerCase();
  if (ascii.length === 0 || ascii.length > 253) return null;
  const labels = ascii.split('.');
  if (labels.length < 2 || !labels.every((l) => LABEL.test(l))) return null;
  const tld = labels[labels.length - 1]!;
  if (!/^(?:[a-z]{2,63}|xn--[a-z0-9-]{1,59})$/.test(tld)) return null;
  return ascii;
}

/** Validates one address; returns an issue code or null. */
export function checkAddress(address: EmailAddress): AddressIssueCode | null {
  const name = address.name ?? '';
  if (typeof address.address !== 'string') return 'invalid_address';
  if (INJECTION.test(address.address) || INJECTION.test(name)) return 'header_injection';
  if (hasControlChars(address.address)) return 'invalid_address';
  if (hasControlChars(name)) return 'invalid_name';
  if (name.length > 256) return 'too_long';
  const value = address.address.trim();
  if (value.length === 0 || value.length > 320)
    return value.length === 0 ? 'invalid_address' : 'too_long';
  const at = value.lastIndexOf('@');
  if (at <= 0 || at === value.length - 1) return 'invalid_address';
  const local = value.slice(0, at);
  const domain = value.slice(at + 1);
  if (local.length > 64) return 'too_long';
  if (/[^ -~]/.test(local)) return 'non_ascii_local_part';
  if (!LOCAL_PART.test(local)) return 'invalid_address';
  if (normalizeDomain(domain) === null) return 'invalid_address';
  return null;
}

/** Display-name cleanup for outgoing headers: no controls, no bidi overrides. */
export function cleanOutgoingName(name: string | null): string | null {
  if (name === null) return null;
  const cleaned = collapseWhitespace(name.replace(CONTROL_CHARS, ' ').replace(BIDI_CONTROLS, ''));
  return cleaned.length > 0 ? cleaned : null;
}

function nameContainsOtherAddress(address: EmailAddress): boolean {
  if (!address.name) return false;
  const found = address.name.match(/[^\s<>()"'@,;:]+@[^\s<>()"'@,;:]+\.[^\s<>()"'@,;:]+/g);
  if (!found) return false;
  const real = address.address.trim().toLowerCase();
  return found.some((candidate) => candidate.toLowerCase() !== real);
}

export interface RecipientLimits {
  /** Total recipients across To, Cc and Bcc. Default 300. */
  maxRecipients: number;
  /** Per field (matches the API schema). Default 500. */
  maxPerField: number;
}

export const DEFAULT_RECIPIENT_LIMITS: Readonly<RecipientLimits> = Object.freeze({
  maxRecipients: 300,
  maxPerField: 500,
});

export interface RecipientValidation {
  ok: boolean;
  /** De-duplicated (case-insensitive), cleaned recipients. To wins over Cc over Bcc. */
  to: EmailAddress[];
  cc: EmailAddress[];
  bcc: EmailAddress[];
  total: number;
  issues: AddressIssue[];
  warnings: AddressWarning[];
  tooMany: boolean;
}

/**
 * Validates and de-duplicates outgoing recipients. Rejects CR/LF/NUL in any
 * name or address (header injection), other control characters, invalid or
 * overlong addresses, non-ASCII local parts (SMTPUTF8 is not assumed) and
 * recipient counts over the limits. Warns when a display name contains a
 * different email address (a classic spoofing trick in pasted contacts).
 */
export function validateRecipients(
  input: { to: readonly EmailAddress[]; cc: readonly EmailAddress[]; bcc: readonly EmailAddress[] },
  limits: Partial<RecipientLimits> = {},
): RecipientValidation {
  const l = { ...DEFAULT_RECIPIENT_LIMITS, ...limits };
  const issues: AddressIssue[] = [];
  const warnings: AddressWarning[] = [];
  const seen = new Set<string>();
  const out: Record<'to' | 'cc' | 'bcc', EmailAddress[]> = { to: [], cc: [], bcc: [] };
  let tooMany = false;
  for (const field of ['to', 'cc', 'bcc'] as const) {
    const list = input[field];
    if (list.length > l.maxPerField) tooMany = true;
    list.slice(0, l.maxPerField).forEach((address, index) => {
      const code = checkAddress(address);
      if (code) {
        issues.push({ field, index, code });
        return;
      }
      if (nameContainsOtherAddress(address))
        warnings.push({ field, index, code: 'display_name_contains_address' });
      const value = address.address.trim();
      const key = value.toLowerCase();
      if (seen.has(key)) return;
      seen.add(key);
      out[field].push({ name: cleanOutgoingName(address.name), address: value });
    });
  }
  const total = out.to.length + out.cc.length + out.bcc.length;
  if (total > l.maxRecipients) tooMany = true;
  return { ok: issues.length === 0 && !tooMany, ...out, total, issues, warnings, tooMany };
}

/**
 * Parses free-form address input ("Ann <ann@example.com>, bob@example.org")
 * with nodemailer's parser. Groups are flattened; entries that fail
 * validation are returned separately (by position, never echoed into logs).
 */
export function parseAddressInput(text: string): { addresses: EmailAddress[]; invalid: number } {
  if (typeof text !== 'string' || text.length === 0) return { addresses: [], invalid: 0 };
  if (INJECTION.test(text)) return { addresses: [], invalid: 1 };
  const parsed = addressparser(text.slice(0, 100_000), { flatten: true });
  const addresses: EmailAddress[] = [];
  let invalid = 0;
  for (const entry of parsed) {
    const candidate: EmailAddress = {
      name: entry.name ? entry.name : null,
      address: entry.address ?? '',
    };
    if (checkAddress(candidate) === null) {
      addresses.push({
        name: cleanOutgoingName(candidate.name),
        address: candidate.address.trim(),
      });
    } else {
      invalid += 1;
    }
  }
  return { addresses, invalid };
}
