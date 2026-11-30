import { describe, expect, it } from 'vitest';
import {
  base64urlToBytes,
  bytesToBase64url,
  creationOptionsFromJSON,
  credentialToJSON,
  credentialToJSONFallback,
  passkeySupport,
  requestOptionsFromJSON,
  webauthnErrorMessage,
} from '../src/lib/webauthn';

const bytes = (...n: number[]) => new Uint8Array(n);
const buf = (...n: number[]) => bytes(...n).buffer;

describe('base64url', () => {
  it('round-trips arbitrary bytes without padding or + and /', () => {
    const all = new Uint8Array(256).map((_, i) => i);
    const enc = bytesToBase64url(all);
    expect(enc).not.toMatch(/[+/=]/);
    expect([...base64urlToBytes(enc)]).toEqual([...all]);
  });

  it('matches known vectors', () => {
    expect(bytesToBase64url(bytes())).toBe('');
    expect(bytesToBase64url(bytes(0xfb))).toBe('-w');
    expect(bytesToBase64url(bytes(0xff, 0xff))).toBe('__8');
    expect(bytesToBase64url(new TextEncoder().encode('hello'))).toBe('aGVsbG8');
    expect([...base64urlToBytes('-w')]).toEqual([0xfb]);
    // Padded input from a lenient server is accepted.
    expect(new TextDecoder().decode(base64urlToBytes('aGVsbG8='))).toBe('hello');
  });

  it('rejects input that is not base64url', () => {
    expect(() => base64urlToBytes('a+b/')).toThrow();
    expect(() => base64urlToBytes('**')).toThrow();
  });

  it('encodes views at an offset correctly', () => {
    const big = bytes(9, 9, 1, 2, 3, 9);
    expect(bytesToBase64url(big.subarray(2, 5))).toBe(bytesToBase64url(bytes(1, 2, 3)));
  });
});

describe('options from JSON (fallback)', () => {
  it('decodes the challenge, user id and excluded credentials for registration', () => {
    const o = creationOptionsFromJSON({
      rp: { id: 'mail.example.com', name: 'Offtray' },
      user: { id: 'AQID', name: 'owner', displayName: 'Owner' },
      challenge: 'BAUG',
      pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
      excludeCredentials: [{ type: 'public-key', id: 'Bwg', transports: ['internal'] }],
      timeout: 60000,
    });
    expect([...new Uint8Array(o.challenge as ArrayBuffer)]).toEqual([4, 5, 6]);
    expect([...new Uint8Array(o.user.id as ArrayBuffer)]).toEqual([1, 2, 3]);
    expect(o.user.name).toBe('owner');
    expect(o.rp.id).toBe('mail.example.com');
    const ex = o.excludeCredentials?.[0];
    expect([...new Uint8Array(ex?.id as ArrayBuffer)]).toEqual([7, 8]);
    expect(ex?.transports).toEqual(['internal']);
    expect(o.timeout).toBe(60000);
  });

  it('decodes the challenge and allowed credentials for sign-in', () => {
    const o = requestOptionsFromJSON({
      challenge: 'CQo',
      rpId: 'mail.example.com',
      allowCredentials: [{ type: 'public-key', id: 'Cw' }],
      userVerification: 'preferred',
    });
    expect([...new Uint8Array(o.challenge as ArrayBuffer)]).toEqual([9, 10]);
    expect([...new Uint8Array(o.allowCredentials?.[0]?.id as ArrayBuffer)]).toEqual([11]);
    expect(o.userVerification).toBe('preferred');
    // Discoverable credentials: no list at all is fine.
    expect(requestOptionsFromJSON({ challenge: 'AA' }).allowCredentials).toBeUndefined();
  });

  it('refuses a missing challenge instead of sending garbage', () => {
    expect(() => requestOptionsFromJSON({})).toThrow(/challenge/);
    expect(() => creationOptionsFromJSON({ challenge: 'AA', user: {} })).toThrow(/user\.id/);
  });
});

describe('credential to JSON', () => {
  it('serializes a registration response', () => {
    const json = credentialToJSONFallback({
      id: 'AQI',
      rawId: buf(1, 2),
      type: 'public-key',
      authenticatorAttachment: 'platform',
      response: {
        clientDataJSON: buf(123, 125),
        attestationObject: buf(0xa0),
        getTransports: () => ['internal', 'hybrid'],
        getAuthenticatorData: () => buf(5),
        getPublicKey: () => buf(6),
        getPublicKeyAlgorithm: () => -7,
      },
      getClientExtensionResults: () => ({ credProps: { rk: true } }),
    });
    expect(json).toEqual({
      id: 'AQI',
      rawId: 'AQI',
      type: 'public-key',
      authenticatorAttachment: 'platform',
      clientExtensionResults: { credProps: { rk: true } },
      response: {
        clientDataJSON: 'e30',
        attestationObject: 'oA',
        authenticatorData: 'BQ',
        transports: ['internal', 'hybrid'],
        publicKey: 'Bg',
        publicKeyAlgorithm: -7,
      },
    });
  });

  it('serializes an assertion response', () => {
    const json = credentialToJSONFallback({
      id: 'AQI',
      rawId: buf(1, 2),
      type: 'public-key',
      response: {
        clientDataJSON: buf(123, 125),
        authenticatorData: buf(1),
        signature: buf(2),
        userHandle: buf(3),
      },
    });
    expect(json.response).toEqual({
      clientDataJSON: 'e30',
      authenticatorData: 'AQ',
      signature: 'Ag',
      userHandle: 'Aw',
    });
    expect(json.authenticatorAttachment).toBeNull();
    expect(json.clientExtensionResults).toEqual({});
  });

  it('prefers the browser’s own toJSON', () => {
    const native = { id: 'x', fromBrowser: true };
    expect(
      credentialToJSON({
        id: 'x',
        rawId: buf(),
        type: 'public-key',
        response: { clientDataJSON: buf() },
        toJSON: () => native,
      }),
    ).toBe(native);
  });
});

describe('passkey support and errors', () => {
  it('explains why passkeys are unavailable', () => {
    const ok = { secure: true, hostname: 'mail.example.com', hasApi: true };
    expect(passkeySupport(ok)).toEqual({ available: true, reason: null });
    expect(passkeySupport({ ...ok, hostname: 'localhost' }).available).toBe(true);
    expect(passkeySupport({ ...ok, hostname: '127.0.0.1' }).reason).toBe('ip-address');
    expect(passkeySupport({ ...ok, hostname: '[::1]' }).reason).toBe('ip-address');
    expect(passkeySupport({ ...ok, secure: false }).reason).toBe('insecure');
    expect(passkeySupport({ ...ok, hasApi: false }).reason).toBe('unsupported');
  });

  it('turns ceremony failures into calm text', () => {
    expect(webauthnErrorMessage(new DOMException('x', 'NotAllowedError'), 'get')).toMatch(
      /cancelled or timed out/,
    );
    expect(webauthnErrorMessage(new DOMException('x', 'InvalidStateError'), 'create')).toMatch(
      /already has a passkey/,
    );
    expect(webauthnErrorMessage(new Error('boom'), 'create')).toMatch(/didn’t complete/);
  });
});
