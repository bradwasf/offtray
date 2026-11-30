import tls from 'node:tls';
import { ProviderError, ProviderPreset, type ServerEndpoint } from '@shm/contracts';
import { afterEach, describe, expect, it } from 'vitest';
import {
  assignRoles,
  classifyAddress,
  IMAP_SMTP_PRESETS,
  isPublicPreset,
  mailboxKey,
  mailboxPath,
  messageKey,
  parseMessageKey,
  providerTlsOptions,
  resolveEndpoint,
  testImapSmtpConnection,
  TLS_KEY_EXCHANGE_GROUPS,
  type EndpointPolicyOptions,
} from '../src';
import { parseCursor } from '../src/cursor';
import { pollSelection } from '../src/sync';
import { UidSet } from '../src/uid-set';
import { createHarness, FAST_TIMEOUTS, PASSWORD, USER, signal, type Harness } from './harness';

const imap = (
  host: string,
  port = 993,
  security: ServerEndpoint['security'] = 'tls',
): ServerEndpoint => ({ host, port, security });

async function policyCategory(
  endpoint: ServerEndpoint,
  options: EndpointPolicyOptions,
  role: 'imap' | 'smtp' = 'imap',
): Promise<string> {
  try {
    const result = await resolveEndpoint(endpoint, role, options);
    return `ok:${result.address}`;
  } catch (err) {
    expect(err).toBeInstanceOf(ProviderError);
    return (err as ProviderError).diagnostic ?? 'error';
  }
}

const publicResolver = (): Promise<Array<{ address: string; family: 4 | 6 }>> =>
  Promise.resolve([{ address: '93.184.215.14', family: 4 }]);
const resolverTo =
  (...addresses: string[]) =>
  (): Promise<Array<{ address: string; family: 4 | 6 }>> =>
    Promise.resolve(
      addresses.map((address) => ({ address, family: address.includes(':') ? 6 : 4 })),
    );

describe('endpoint policy', () => {
  it.each([
    ['127.0.0.1', 'policy:ip-literal'],
    ['10.0.0.5', 'policy:ip-literal'],
    ['::1', 'policy:ip-literal'],
    ['[::1]', 'policy:ip-literal'],
    ['2130706433', 'policy:ip-encoding'],
    ['0x7f000001', 'policy:ip-encoding'],
    ['0177.0.0.1', 'policy:ip-encoding'],
    ['127.1', 'policy:ip-encoding'],
    ['0x7f.1', 'policy:ip-encoding'],
    ['localhost', 'policy:invalid-host'],
    ['mail.localhost', 'policy:localhost'],
    ['bad host.example.com', 'policy:invalid-host'],
    ['fe80::1%en0', 'policy:zone-id'],
  ])('rejects host %s', async (host, diagnostic) => {
    expect(
      await policyCategory(imap(host), { allowPrivateNetwork: false, resolver: publicResolver }),
    ).toBe(diagnostic);
  });

  it.each([
    ['127.0.0.1', 'address-loopback'],
    ['10.1.2.3', 'address-private'],
    ['172.16.9.9', 'address-private'],
    ['192.168.1.1', 'address-private'],
    ['100.64.0.1', 'address-shared'],
    ['169.254.10.10', 'address-link-local'],
    ['169.254.169.254', 'address-metadata'],
    ['100.100.100.200', 'address-metadata'],
    ['168.63.129.16', 'address-metadata'],
    ['0.0.0.0', 'address-unspecified'],
    ['224.0.0.1', 'address-multicast'],
    ['255.255.255.255', 'address-broadcast'],
    ['192.0.2.1', 'address-documentation'],
    ['::1', 'address-loopback'],
    ['::', 'address-unspecified'],
    ['fe80::1', 'address-link-local'],
    ['fd12:3456::1', 'address-unique-local'],
    ['fd00:ec2::254', 'address-metadata'],
    ['ff02::1', 'address-multicast'],
    ['::ffff:127.0.0.1', 'address-loopback'],
    ['::ffff:7f00:1', 'address-loopback'],
    ['::ffff:169.254.169.254', 'address-metadata'],
    ['::ffff:10.0.0.1', 'address-private'],
    ['64:ff9b::a9fe:a9fe', 'address-metadata'],
    ['2002:7f00:1::1', 'address-loopback'],
  ])('rejects a name resolving to %s', async (address, diagnostic) => {
    expect(
      await policyCategory(imap('mail.example.com'), {
        allowPrivateNetwork: false,
        resolver: resolverTo(address),
      }),
    ).toBe(`policy:${diagnostic}`);
  });

  it('validates every resolved address, not just the first', async () => {
    expect(
      await policyCategory(imap('mail.example.com'), {
        allowPrivateNetwork: false,
        resolver: resolverTo('93.184.215.14', '10.0.0.1'),
      }),
    ).toBe('policy:address-private');
  });

  it('accepts a public address and connects to the validated address', async () => {
    expect(
      await policyCategory(imap('Mail.Example.COM.'), {
        allowPrivateNetwork: false,
        resolver: publicResolver,
      }),
    ).toBe('ok:93.184.215.14');
    const resolved = await resolveEndpoint(imap('Mail.Example.COM.'), 'imap', {
      allowPrivateNetwork: false,
      resolver: publicResolver,
    });
    expect(resolved.host).toBe('mail.example.com');
  });

  it('allowPrivateNetwork lifts only the private-address rule', async () => {
    const allow = { allowPrivateNetwork: true };
    expect(
      await policyCategory(imap('mail.example.com'), {
        ...allow,
        resolver: resolverTo('192.168.1.10'),
      }),
    ).toBe('ok:192.168.1.10');
    expect(await policyCategory(imap('192.168.1.10'), allow)).toBe('ok:192.168.1.10');
    expect(
      await policyCategory(imap('mail.example.com'), {
        ...allow,
        resolver: resolverTo('169.254.169.254'),
      }),
    ).toBe('policy:address-metadata');
    expect(
      await policyCategory(imap('mail.example.com'), { ...allow, resolver: resolverTo('0.0.0.0') }),
    ).toBe('policy:address-unspecified');
    expect(await policyCategory(imap('2130706433'), allow)).toBe('policy:ip-encoding');
    // Ports and TLS rules are unchanged.
    expect(await policyCategory(imap('192.168.1.10', 25), allow)).toBe('policy:port-25');
    expect(await policyCategory(imap('192.168.1.10', 10993), allow)).toBe('policy:port');
  });

  it.each([
    [imap('mail.example.com', 993, 'tls'), 'imap', 'ok:93.184.215.14'],
    [imap('mail.example.com', 143, 'starttls'), 'imap', 'ok:93.184.215.14'],
    [imap('mail.example.com', 143, 'tls'), 'imap', 'policy:port-security'],
    [imap('mail.example.com', 993, 'starttls'), 'imap', 'policy:port-security'],
    [imap('mail.example.com', 465, 'tls'), 'smtp', 'ok:93.184.215.14'],
    [imap('mail.example.com', 587, 'starttls'), 'smtp', 'ok:93.184.215.14'],
    [imap('mail.example.com', 25, 'starttls'), 'smtp', 'policy:port-25'],
    [imap('mail.example.com', 2525, 'starttls'), 'smtp', 'policy:port'],
    [imap('mail.example.com', 993, 'tls'), 'smtp', 'policy:port'],
  ] as const)('port policy %j as %s', async (endpoint, role, expected) => {
    expect(
      await policyCategory(
        endpoint,
        { allowPrivateNetwork: false, resolver: publicResolver },
        role,
      ),
    ).toBe(expected);
  });

  it('never allows port 25, even with non-standard ports enabled', async () => {
    expect(
      await policyCategory(imap('mail.example.com', 25), {
        allowPrivateNetwork: true,
        allowNonStandardPorts: true,
        resolver: publicResolver,
      }),
    ).toBe('policy:port-25');
  });

  it('maps DNS failures', async () => {
    const notFound = (): Promise<never> =>
      Promise.reject(Object.assign(new Error('x'), { code: 'ENOTFOUND' }));
    const again = (): Promise<never> =>
      Promise.reject(Object.assign(new Error('x'), { code: 'EAI_AGAIN' }));
    await expect(
      resolveEndpoint(imap('mail.example.com'), 'imap', {
        allowPrivateNetwork: false,
        resolver: notFound,
      }),
    ).rejects.toMatchObject({
      category: 'permanent',
    });
    await expect(
      resolveEndpoint(imap('mail.example.com'), 'imap', {
        allowPrivateNetwork: false,
        resolver: again,
      }),
    ).rejects.toMatchObject({
      category: 'transient',
    });
  });

  it('classifies public IPv6 as public', () => {
    expect(classifyAddress('2606:4700::6810:84e5')).toBe('public');
    expect(classifyAddress('8.8.8.8')).toBe('public');
  });
});

describe('public presets never get the private-network exception', () => {
  const harnesses: Harness[] = [];
  afterEach(async () => {
    for (const h of harnesses.splice(0)) {
      await h.close();
    }
  });

  it('ignores allowPrivateNetwork for a public preset', async () => {
    const h = await createHarness();
    harnesses.push(h);
    const adapter = h.createAdapter({ presetId: 'fastmail', allowPrivateNetwork: true });
    await expect(adapter.connect(signal())).rejects.toMatchObject({
      category: 'permanent',
      diagnostic: 'policy:address-loopback',
    });
    expect(h.imap.connectionCount).toBe(0);
    expect(isPublicPreset('fastmail')).toBe(true);
    expect(isPublicPreset('custom')).toBe(false);
  });
});

describe('TLS policy', () => {
  it('builds options with TLS 1.2 minimum, hybrid PQ first, verification on', () => {
    const options = providerTlsOptions({ expectedName: 'imap.example.com' });
    expect(options).toMatchObject({
      minVersion: 'TLSv1.2',
      maxVersion: 'TLSv1.3',
      ecdhCurve: 'X25519MLKEM768:X25519:P-256',
      rejectUnauthorized: true,
      servername: 'imap.example.com',
    });
    expect(TLS_KEY_EXCHANGE_GROUPS.split(':')[0]).toBe('X25519MLKEM768');
    expect(options.ca).toBeUndefined();
    const withCa = providerTlsOptions({ expectedName: 'imap.example.com', extraCaPem: 'PEM' });
    expect(withCa.ca).toEqual([...tls.rootCertificates, 'PEM']);
  });

  it('checks the identity against the configured name, not the connected address', () => {
    const options = providerTlsOptions({ expectedName: 'imap.example.com' });
    const cert = {
      subject: { CN: 'other.example.com' },
      subjectaltname: 'DNS:other.example.com',
    } as unknown as tls.PeerCertificate;
    expect(options.checkServerIdentity?.('127.0.0.1', cert)).toBeInstanceOf(Error);
    const good = {
      subject: { CN: 'imap.example.com' },
      subjectaltname: 'DNS:imap.example.com',
    } as unknown as tls.PeerCertificate;
    expect(options.checkServerIdentity?.('127.0.0.1', good)).toBeUndefined();
  });

  const harnesses: Harness[] = [];
  afterEach(async () => {
    for (const h of harnesses.splice(0)) {
      await h.close();
    }
  });

  it('both clients negotiate the hybrid post-quantum group when the server offers it', async () => {
    const h = await createHarness({ smtpMode: 'starttls' });
    harnesses.push(h);
    const result = await testImapSmtpConnection(
      {
        imap: h.imapEndpoint(),
        smtp: h.smtpEndpoint(),
        auth: { type: 'password', username: USER, password: PASSWORD },
        allowPrivateNetwork: true,
      },
      {
        resolver: h.resolver,
        allowNonStandardPorts: true,
        extraCaPem: h.pki.caCertPem,
        timeouts: FAST_TIMEOUTS,
      },
    );
    for (const name of ['imap_connect', 'smtp_connect'] as const) {
      expect(result.steps.find((s) => s.name === name)?.tls).toMatchObject({
        protocol: 'TLSv1.3',
        keyExchangeGroup: 'X25519MLKEM768',
        postQuantum: true,
      });
    }
  });

  it('falls back to a classical group on a TLS 1.2 / P-256 server and says so', async () => {
    const h = await createHarness({ serverTls: { maxVersion: 'TLSv1.2', ecdhCurve: 'P-256' } });
    harnesses.push(h);
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    expect(adapter.tlsInfo()).toMatchObject({ protocol: 'TLSv1.2', postQuantum: false });
    expect(adapter.tlsInfo()?.cipher).toMatch(/^TLS_ECDHE_/);
  });

  it('the group list reaches both clients: a server offering only P-384 is refused', async () => {
    const h = await createHarness({ serverTls: { ecdhCurve: 'P-384' } });
    harnesses.push(h);
    const adapter = h.createAdapter();
    await expect(adapter.connect(signal())).rejects.toMatchObject({ category: 'tls' });
    const outcome = await adapter.send(
      {
        raw: new TextEncoder().encode('Subject: x\r\n\r\nx'),
        envelope: { from: USER, to: ['to@example.test'] },
        identityKey: 'primary',
        draftKey: null,
        messageId: '<x@example.test>',
      },
      signal(),
    );
    expect(outcome).toMatchObject({ status: 'rejected', error: { category: 'tls' } });
    expect(h.imap.authLog).toHaveLength(0);
    expect(h.smtp.authLog).toHaveLength(0);
  });

  it('a TLS 1.0/1.1-only server is refused', async () => {
    const h = await createHarness({ serverTls: { minVersion: 'TLSv1', maxVersion: 'TLSv1.1' } });
    harnesses.push(h);
    const adapter = h.createAdapter();
    await expect(adapter.connect(signal())).rejects.toMatchObject({ category: 'tls' });
  });
});

describe('keys', () => {
  it('round-trips any folder path, unambiguously', () => {
    for (const path of [
      'INBOX',
      'Archive/2026',
      'a:b:c',
      'Ünïcode & "quotes"',
      'dots.and/slashes\\back',
      '日本語',
    ]) {
      const key = messageKey(path, 4294967295, 7);
      expect(parseMessageKey(key)).toEqual({
        mailboxKey: mailboxKey(path),
        path,
        uidValidity: 4294967295,
        uid: 7,
      });
      expect(mailboxPath(mailboxKey(path))).toBe(path);
      expect(key.split(':')).toHaveLength(3);
    }
  });

  it.each([
    '',
    'abc',
    'SU5CT1g:0:1',
    'SU5CT1g:1:0',
    'SU5CT1g:1:2:3',
    'SU5CT1g:x:1',
    '!!:1:1',
    'SU5CT1g:99999999999:1',
  ])('rejects malformed key %j as not_found', (key) => {
    expect(() => parseMessageKey(key)).toThrow(
      expect.objectContaining({ category: 'not_found' }) as Error,
    );
  });
});

describe('uid sets and cursors', () => {
  it('keeps UIDs as compact ranges', () => {
    const set = UidSet.from([5, 1, 2, 3, 9, 10]);
    expect(set.toString()).toBe('1:3,5,9:10');
    set.add(4);
    set.delete(10);
    expect(set.toString()).toBe('1:5,9');
    expect(UidSet.parse(set.toString()).size).toBe(6);
    expect([...set.descending()]).toEqual([9, 5, 4, 3, 2, 1]);
    expect(set.has(9) && !set.has(6)).toBe(true);
  });

  it('bounds the flag re-poll and rotates through older messages', () => {
    const known = UidSet.from(Array.from({ length: 20 }, (_v, i) => i + 1));
    const first = pollSelection(known, 0, 6);
    expect(first.uids).toHaveLength(6);
    expect(first.uids).toEqual(expect.arrayContaining([20, 19, 18]));
    const second = pollSelection(known, first.nextOffset, 6);
    expect(second.uids.filter((u) => u < 18)).not.toEqual(first.uids.filter((u) => u < 18));
  });

  it('rejects malformed cursors', () => {
    expect(() => parseCursor('{}')).toThrow(
      expect.objectContaining({ category: 'invalid_cursor' }) as Error,
    );
    expect(() =>
      parseCursor(
        JSON.stringify({
          version: 1,
          since: null,
          folders: { x: { v: 1, n: 1, m: null, k: '1:a', i: null, p: 0 } },
          mailboxes: {},
          done: 0,
        }),
      ),
    ).toThrow(expect.objectContaining({ category: 'invalid_cursor' }) as Error);
  });
});

describe('roles', () => {
  it('prefers SPECIAL-USE attributes and assigns each role once', () => {
    const roles = assignRoles(
      [
        { path: 'INBOX', delimiter: '/', flags: new Set() },
        { path: 'Sent', delimiter: '/', flags: new Set() },
        { path: 'Gesendet', delimiter: '/', flags: new Set(['\\Sent']) },
        { path: 'Other', delimiter: '/', flags: new Set(['\\Sent']) },
      ],
      true,
    );
    expect(roles.get('Gesendet')).toBe('sent');
    expect(roles.get('Other')).toBeUndefined();
    expect(roles.get('Sent')).toBeUndefined(); // no guessing when SPECIAL-USE is advertised
  });

  it('falls back to INBOX-namespace names without SPECIAL-USE', () => {
    const roles = assignRoles(
      [
        { path: 'INBOX', delimiter: '.', flags: new Set() },
        { path: 'INBOX.Sent', delimiter: '.', flags: new Set() },
        { path: 'INBOX.Trash', delimiter: '.', flags: new Set() },
        { path: 'INBOX.Projects.Trash', delimiter: '.', flags: new Set() },
      ],
      false,
    );
    expect(roles.get('INBOX.Sent')).toBe('sent');
    expect(roles.get('INBOX.Trash')).toBe('trash');
    expect(roles.get('INBOX.Projects.Trash')).toBeUndefined();
  });
});

describe('presets', () => {
  it('are valid, honest and safe', () => {
    for (const preset of IMAP_SMTP_PRESETS) {
      expect(ProviderPreset.parse(preset)).toEqual(preset);
      expect(preset.provider).toBe('imap-smtp');
      expect(preset.status).not.toBe('live-tested');
      if (preset.imap) {
        expect([993, 143]).toContain(preset.imap.port);
      }
      if (preset.smtp) {
        expect([465, 587]).toContain(preset.smtp.port);
      }
      expect(preset.notes.join(' ')).not.toMatch(
        /disable (two|2)-?factor|turn off .*(mfa|two-factor|advanced data protection)/i,
      );
    }
    const ids = IMAP_SMTP_PRESETS.map((p) => p.id);
    expect(ids).not.toContain('gmail');
    expect(ids.some((id) => /outlook|microsoft|hotmail|office/.test(id))).toBe(false);
    expect(IMAP_SMTP_PRESETS.find((p) => p.id === 'icloud')?.authMethods).toEqual(['app-password']);
  });
});
