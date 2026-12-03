import { MicrosoftTenant } from '@offtray/contracts';
import { describe, expect, it } from 'vitest';
import { registeredRedirectUri } from '../src/features/settings/MicrosoftOAuth';

describe('Microsoft redirect URI to register', () => {
  it('drops the port of a loopback URI (Microsoft ignores it when matching)', () => {
    expect(registeredRedirectUri('http://127.0.0.1:4317/api/v1/oauth/callback')).toBe(
      'http://127.0.0.1/api/v1/oauth/callback',
    );
  });

  it('keeps HTTPS URIs exactly as the server uses them', () => {
    expect(registeredRedirectUri('https://mail.example.org:8443/api/v1/oauth/callback')).toBe(
      'https://mail.example.org:8443/api/v1/oauth/callback',
    );
    expect(registeredRedirectUri('not a url')).toBe('not a url');
  });
});

describe('Microsoft tenants', () => {
  it('accepts the documented forms only', () => {
    for (const ok of [
      'common',
      'consumers',
      'organizations',
      '00000000-0000-4000-8000-0000000000aa',
      'contoso.onmicrosoft.example',
    ])
      expect(MicrosoftTenant.safeParse(ok).success, ok).toBe(true);
    for (const bad of ['', 'contoso', 'common/../x', 'a b.example.com', 'x.example.com/'])
      expect(MicrosoftTenant.safeParse(bad).success, bad).toBe(false);
  });
});
