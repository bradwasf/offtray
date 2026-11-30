/**
 * Provider presets for generic IMAP/SMTP accounts.
 *
 * Every hostname, port and credential requirement below was checked against
 * the provider's own help page (`helpUrl`) on 2026-11-30; see the README for
 * the verification table. None is `live-tested`: the adapter is exercised
 * only against in-process fakes. Gmail and Microsoft accounts use their API
 * adapters and deliberately have no IMAP preset here.
 */
import { ProviderPreset } from '@shm/contracts';

export const CUSTOM_PRESET_ID = 'custom';

/** Behaviour the contract's ProviderPreset cannot express yet (see README: requested contract changes). */
export interface PresetBehaviour {
  /** The provider stores a Sent copy of mail submitted over SMTP by itself. */
  automaticSentCopy: boolean;
}

const presets: ProviderPreset[] = [
  {
    id: 'icloud',
    name: 'iCloud Mail',
    provider: 'imap-smtp',
    status: 'implemented',
    domains: ['icloud.com', 'me.com', 'mac.com'],
    imap: { host: 'imap.mail.me.com', port: 993, security: 'tls' },
    smtp: { host: 'smtp.mail.me.com', port: 587, security: 'starttls' },
    authMethods: ['app-password'],
    helpUrl: 'https://support.apple.com/en-us/102525',
    notes: [
      'Requires an app-specific password created in your Apple Account settings; your Apple Account password will not work.',
      'Use your full iCloud Mail address as the user name.',
    ],
  },
  {
    id: 'fastmail',
    name: 'Fastmail',
    provider: 'imap-smtp',
    status: 'implemented',
    domains: ['fastmail.com', 'fastmail.fm'],
    imap: { host: 'imap.fastmail.com', port: 993, security: 'tls' },
    smtp: { host: 'smtp.fastmail.com', port: 465, security: 'tls' },
    authMethods: ['app-password'],
    helpUrl: 'https://www.fastmail.help/hc/en-us/articles/1500000278342-Server-names-and-ports',
    notes: [
      'Requires an app password; your regular Fastmail password will not work.',
      'IMAP and SMTP are not included in Basic plans.',
      'Use your full Fastmail address as the user name.',
    ],
  },
  {
    id: 'yahoo',
    name: 'Yahoo Mail',
    provider: 'imap-smtp',
    status: 'implemented',
    domains: ['yahoo.com', 'ymail.com', 'rocketmail.com'],
    imap: { host: 'imap.mail.yahoo.com', port: 993, security: 'tls' },
    smtp: { host: 'smtp.mail.yahoo.com', port: 465, security: 'tls' },
    authMethods: ['app-password'],
    helpUrl: 'https://help.yahoo.com/kb/SLN4075.html',
    notes: ['Generate an app password in your Yahoo account security settings and use it here.'],
  },
  {
    id: 'aol',
    name: 'AOL Mail',
    provider: 'imap-smtp',
    status: 'implemented',
    domains: ['aol.com'],
    imap: { host: 'imap.aol.com', port: 993, security: 'tls' },
    smtp: { host: 'smtp.aol.com', port: 465, security: 'tls' },
    authMethods: ['app-password'],
    helpUrl:
      'https://help.aol.com/articles/how-do-i-use-other-email-applications-to-send-and-receive-my-aol-mail',
    notes: ['Generate an app password in your AOL account security settings and use it here.'],
  },
  {
    id: 'zoho',
    name: 'Zoho Mail (personal and free organization accounts)',
    provider: 'imap-smtp',
    status: 'implemented',
    domains: ['zoho.com', 'zohomail.com'],
    imap: { host: 'imap.zoho.com', port: 993, security: 'tls' },
    smtp: { host: 'smtp.zoho.com', port: 465, security: 'tls' },
    authMethods: ['app-password', 'password'],
    helpUrl: 'https://www.zoho.com/mail/help/imap-access.html',
    notes: [
      'Turn on IMAP Access in Zoho Mail settings (Mail Accounts) first.',
      'Newly created free-plan accounts do not include IMAP access.',
      'With two-factor authentication or SAML sign-in, use an application-specific password.',
      'These hosts are for the zoho.com data center. Accounts in other regions use the servers shown under "Server Configuration Details" in Zoho Mail settings; use the Custom entry for those.',
    ],
  },
  {
    id: 'zoho-pro',
    name: 'Zoho Mail (paid organization accounts)',
    provider: 'imap-smtp',
    status: 'implemented',
    domains: [],
    imap: { host: 'imappro.zoho.com', port: 993, security: 'tls' },
    smtp: { host: 'smtppro.zoho.com', port: 465, security: 'tls' },
    authMethods: ['app-password', 'password'],
    helpUrl: 'https://www.zoho.com/mail/help/imap-access.html',
    notes: [
      'For paid organization accounts on your own domain; use your full address as the user name.',
      'Your administrator may restrict IMAP access.',
      'With two-factor authentication or SAML sign-in, use an application-specific password.',
      'These hosts are for the zoho.com data center; accounts in other regions use the servers shown in Zoho Mail settings (Custom entry).',
    ],
  },
  {
    id: 'gmx',
    name: 'GMX (gmx.com)',
    provider: 'imap-smtp',
    status: 'implemented',
    domains: ['gmx.com'],
    imap: { host: 'imap.gmx.com', port: 993, security: 'tls' },
    smtp: { host: 'mail.gmx.com', port: 465, security: 'tls' },
    authMethods: ['password'],
    helpUrl: 'https://support.gmx.com/pop-imap/imap/server.html',
    notes: [
      'POP3/IMAP access is switched off by default; turn it on in your GMX mail settings first.',
      'Requires TLS 1.2 or newer.',
    ],
  },
  {
    id: 'mail-com',
    name: 'mail.com',
    provider: 'imap-smtp',
    status: 'implemented',
    domains: ['mail.com'],
    imap: { host: 'imap.mail.com', port: 993, security: 'tls' },
    smtp: { host: 'smtp.mail.com', port: 465, security: 'tls' },
    authMethods: ['password'],
    helpUrl: 'https://support.mail.com/pop-imap/imap/server.html',
    notes: [
      'POP3/IMAP access is switched off by default; activate POP3/IMAP in your mail.com settings first.',
    ],
  },
  {
    id: CUSTOM_PRESET_ID,
    name: 'Custom IMAP/SMTP',
    provider: 'imap-smtp',
    status: 'fixture-tested',
    domains: [],
    imap: null,
    smtp: null,
    authMethods: ['password', 'app-password'],
    helpUrl: null,
    notes: [
      'Implicit TLS (IMAP 993, SMTP 465) or mandatory STARTTLS (IMAP 143, SMTP 587) only; plaintext is never used.',
      'Certificates are always verified. A private server may supply its own CA certificate.',
      'Servers on a private or local network need your explicit approval.',
    ],
  },
];

/** Validated at load time so a typo fails fast. */
export const IMAP_SMTP_PRESETS: readonly ProviderPreset[] = presets.map((p) =>
  ProviderPreset.parse(p),
);

const BEHAVIOUR: Record<string, PresetBehaviour> = {
  // No provider page consulted states that SMTP submissions are saved to Sent
  // automatically, so the adapter appends the copy for every preset. A
  // duplicate is recoverable; a missing Sent copy is not.
};

export function presetById(id: string | null): ProviderPreset | null {
  return IMAP_SMTP_PRESETS.find((p) => p.id === id) ?? null;
}

export function presetBehaviour(id: string | null): PresetBehaviour {
  return (id !== null ? BEHAVIOUR[id] : undefined) ?? { automaticSentCopy: false };
}

/** Public provider presets never get the private-network exception. */
export function isPublicPreset(id: string | null): boolean {
  return id !== null && id !== CUSTOM_PRESET_ID && presetById(id) !== null;
}
