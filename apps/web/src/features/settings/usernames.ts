import type { AccountTestResult, ImapSmtpSettings } from '@offtray/contracts';

/** A form of the account's address used as a login name. */
export type UsernameForm = 'email-address' | 'local-part';

export interface UsernameGuidance {
  imap: UsernameForm;
  /** The one form the server tries next if `imap` is rejected. */
  imapFallback: UsernameForm | null;
  smtp: UsernameForm;
}

/**
 * Presets whose provider documents different IMAP and SMTP user names.
 * Mirrors `username_guidance` in `crates/offtray-provider-imap/src/presets.rs`.
 *
 * iCloud Mail (https://support.apple.com/en-us/102525): IMAP is "usually the
 * name of your iCloud Mail email address", the full address if that does not
 * work; SMTP is "Your full iCloud Mail email address". Not live-tested.
 */
export const USERNAME_GUIDANCE: Readonly<Record<string, UsernameGuidance>> = {
  icloud: { imap: 'local-part', imapFallback: 'email-address', smtp: 'email-address' },
};

export function guidanceFor(presetId: string | null | undefined): UsernameGuidance | null {
  return (presetId && USERNAME_GUIDANCE[presetId]) || null;
}

/** That form of `address`, or null when it is not `name@domain`. */
export function usernameForm(address: string, form: UsernameForm): string | null {
  const a = address.trim();
  const at = a.lastIndexOf('@');
  if (at <= 0 || at === a.length - 1) return null;
  return form === 'local-part' ? a.slice(0, at) : a;
}

export interface DerivedUsernames {
  imap: string;
  imapFallback: string | null;
  smtp: string;
}

export function deriveUsernames(g: UsernameGuidance, address: string): DerivedUsernames | null {
  const imap = usernameForm(address, g.imap);
  const smtp = usernameForm(address, g.smtp);
  const imapFallback = g.imapFallback ? usernameForm(address, g.imapFallback) : null;
  if (!imap || !smtp || (g.imapFallback && !imapFallback)) return null;
  return { imap, imapFallback: imapFallback === imap ? null : imapFallback, smtp };
}

export interface UsernameInput {
  email: string;
  password: string;
  /** What the owner typed as the (IMAP) user name; empty when untouched. */
  username: string;
  /** What the owner typed as the SMTP user name; empty when untouched. */
  smtpUsername: string;
  guidance: UsernameGuidance | null;
}

/**
 * The auth object of the request. A typed user name is sent exactly as typed
 * and never gets a fallback; only a user name derived from the preset's
 * guidance carries `imapUsernameFallback`.
 */
export function buildAuth(i: UsernameInput): ImapSmtpSettings['auth'] {
  const email = i.email.trim();
  const typed = i.username.trim();
  const typedSmtp = i.smtpUsername.trim();
  const derived = i.guidance ? deriveUsernames(i.guidance, email) : null;
  const username = typed || derived?.imap || email;
  const smtp = typedSmtp || derived?.smtp || '';
  return {
    type: 'password',
    username,
    ...(smtp && smtp !== username ? { smtpUsername: smtp } : {}),
    ...(!typed && derived?.imapFallback ? { imapUsernameFallback: derived.imapFallback } : {}),
    password: i.password,
  };
}

type StepName = AccountTestResult['steps'][number]['name'];

/** Plain-language explanation of a failed connection-test step. */
export const STEP_FAILURE: Record<StepName, string> = {
  resolve: 'The server’s name couldn’t be found or isn’t allowed. Check the host name.',
  imap_connect:
    'Couldn’t open a secure connection to the incoming mail (IMAP) server. Check the host, port and security setting.',
  imap_auth:
    'The incoming mail (IMAP) server didn’t accept the user name and password. Check both; many providers need an app password.',
  imap_capabilities: 'Signed in, but the server’s folders and features couldn’t be read.',
  smtp_connect:
    'Couldn’t open a secure connection to the outgoing mail (SMTP) server. Check the host, port and security setting.',
  smtp_auth:
    'The outgoing mail (SMTP) server didn’t accept the user name and password. Some providers need a different user name for sending.',
};

/** The first failed step, for the summary above the step list. */
export function firstFailure(result: AccountTestResult): StepName | null {
  return result.steps.find((s) => !s.ok)?.name ?? null;
}
