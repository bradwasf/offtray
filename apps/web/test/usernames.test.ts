import { ImapSmtpSettings } from '@offtray/contracts';
import { describe, expect, it } from 'vitest';
import {
  STEP_FAILURE,
  buildAuth,
  deriveUsernames,
  firstFailure,
  guidanceFor,
  usernameForm,
} from '../src/features/settings/usernames';

const icloud = guidanceFor('icloud');
const base = { password: 'synthetic', username: '', smtpUsername: '' };

describe('user-name guidance', () => {
  it('exists only for presets that document different forms', () => {
    expect(icloud).toEqual({
      imap: 'local-part',
      imapFallback: 'email-address',
      smtp: 'email-address',
    });
    for (const id of ['fastmail', 'example-mail', 'custom', null, undefined])
      expect(guidanceFor(id)).toBeNull();
  });

  it('derives the forms of an address', () => {
    expect(usernameForm(' sam@example.com ', 'local-part')).toBe('sam');
    expect(usernameForm('sam@example.com', 'email-address')).toBe('sam@example.com');
    expect(usernameForm('sam', 'local-part')).toBeNull();
    expect(usernameForm('@example.com', 'local-part')).toBeNull();
    expect(usernameForm('sam@', 'email-address')).toBeNull();
    expect(deriveUsernames(icloud!, 'sam@example.com')).toEqual({
      imap: 'sam',
      imapFallback: 'sam@example.com',
      smtp: 'sam@example.com',
    });
    expect(deriveUsernames(icloud!, 'not an address')).toBeNull();
  });
});

describe('buildAuth', () => {
  const valid = (auth: ImapSmtpSettings['auth']) =>
    ImapSmtpSettings.parse({
      imap: { host: 'imap.example.com', port: 993, security: 'tls' },
      smtp: { host: 'smtp.example.com', port: 587, security: 'starttls' },
      auth,
    }).auth;

  it('derived names carry the one IMAP fallback and a separate SMTP name', () => {
    const auth = buildAuth({ ...base, email: 'sam@example.com', guidance: icloud });
    expect(valid(auth)).toEqual({
      type: 'password',
      username: 'sam',
      smtpUsername: 'sam@example.com',
      imapUsernameFallback: 'sam@example.com',
      password: 'synthetic',
    });
  });

  it('a typed IMAP name is sent exactly, without a fallback', () => {
    const auth = buildAuth({
      ...base,
      username: 'sam@example.com',
      email: 'sam@example.com',
      guidance: icloud,
    });
    expect(auth.username).toBe('sam@example.com');
    expect(auth.imapUsernameFallback).toBeUndefined();
    // Same as SMTP's derived name: nothing separate to send.
    expect(auth.smtpUsername).toBeUndefined();
    const typedNamePart = buildAuth({
      ...base,
      username: 'sam',
      email: 'sam@example.com',
      guidance: icloud,
    });
    expect(typedNamePart.imapUsernameFallback).toBeUndefined();
  });

  it('a typed SMTP name replaces the derived one', () => {
    const auth = buildAuth({
      ...base,
      smtpUsername: 'sender',
      email: 'sam@example.com',
      guidance: icloud,
    });
    expect(auth.smtpUsername).toBe('sender');
    expect(auth.imapUsernameFallback).toBe('sam@example.com');
  });

  it('without guidance: one user name (the address by default), optional SMTP name', () => {
    expect(valid(buildAuth({ ...base, email: 'sam@example.com', guidance: null }))).toEqual({
      type: 'password',
      username: 'sam@example.com',
      password: 'synthetic',
    });
    const separate = buildAuth({
      ...base,
      username: 'sam',
      smtpUsername: 'sam-out',
      email: 'sam@example.com',
      guidance: null,
    });
    expect(valid(separate)).toEqual({
      type: 'password',
      username: 'sam',
      smtpUsername: 'sam-out',
      password: 'synthetic',
    });
  });
});

describe('connection test failures', () => {
  it('names the first failed step in plain language', () => {
    const step = (name: 'imap_connect' | 'imap_auth' | 'smtp_auth', ok: boolean) => ({
      name,
      ok,
      errorCategory: ok ? null : ('auth' as const),
      message: null,
      tls: null,
    });
    expect(
      firstFailure({
        ok: false,
        steps: [step('imap_connect', true), step('imap_auth', true), step('smtp_auth', false)],
        capabilities: null,
      }),
    ).toBe('smtp_auth');
    expect(firstFailure({ ok: true, steps: [step('imap_auth', true)], capabilities: null })).toBe(
      null,
    );
    expect(STEP_FAILURE.smtp_auth).toMatch(/outgoing mail \(SMTP\)/);
    expect(STEP_FAILURE.imap_auth).toMatch(/incoming mail \(IMAP\)/);
  });
});
