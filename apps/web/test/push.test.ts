import { describe, expect, it } from 'vitest';
import { MAX_PAYLOAD_CHARS, NOTIFICATION_TAG, noticeFor, parsePushPayload } from '../src/sw/push';

const APP = 'Offtray';
const body = (text: string | null | undefined) => noticeFor(text, APP).body;

describe('push payloads', () => {
  it('new mail, with and without a count', () => {
    expect(body('{"v":1,"kind":"new_mail"}')).toBe('New email');
    expect(body('{"v":1,"kind":"new_mail","count":1}')).toBe('New email');
    expect(body('{"v":1,"kind":"new_mail","count":3}')).toBe('3 new emails');
    expect(body('{"v":1,"kind":"new_mail","count":999}')).toBe('999 new emails');
    expect(body('{"v":1,"kind":"new_mail","count":12000}')).toBe('999+ new emails');
  });

  it('the test notification', () => {
    expect(body('{"v":1,"kind":"test"}')).toBe('Test notification');
  });

  it('title is the app name, one coalescing tag, never re-alerting', () => {
    const n = noticeFor('{"v":1,"kind":"new_mail","count":2}', APP);
    expect(n).toEqual({
      title: APP,
      body: '2 new emails',
      tag: NOTIFICATION_TAG,
      renotify: false,
    });
    expect(NOTIFICATION_TAG).toBe('offtray-new-mail');
  });

  it('anything else still shows the generic notice (iOS requires one) and nothing from the payload', () => {
    const hostile = [
      null,
      undefined,
      '',
      'not json',
      '[]',
      'null',
      '42',
      '"new_mail"',
      '{"v":2,"kind":"new_mail","count":3}',
      '{"kind":"new_mail","count":3}',
      '{"v":1,"kind":"mail_body","subject":"Quarterly numbers"}',
      '{"v":1,"kind":"new_mail","count":0}',
      '{"v":1,"kind":"new_mail","count":-4}',
      '{"v":1,"kind":"new_mail","count":2.5}',
      '{"v":1,"kind":"new_mail","count":"7"}',
      '{"v":1,"kind":"new_mail","count":1e400}',
      '{"v":1,"kind":"new_mail","count":3,"subject":"Lunch?","from":"sam@example.com"}',
      `{"v":1,"kind":"test","pad":"${'x'.repeat(MAX_PAYLOAD_CHARS)}"}`,
    ];
    for (const text of hostile) {
      const n = noticeFor(text, APP);
      expect(n.title, String(text)).toBe(APP);
      expect(['New email', '3 new emails']).toContain(n.body);
      expect(JSON.stringify(n)).not.toMatch(/Lunch|sam@|Quarterly/);
    }
    // Extra fields are ignored, never shown.
    expect(body('{"v":1,"kind":"new_mail","count":3,"subject":"Lunch?"}')).toBe('3 new emails');
  });

  it('parses exactly the contract', () => {
    expect(parsePushPayload('{"v":1,"kind":"test"}')).toEqual({ v: 1, kind: 'test' });
    expect(parsePushPayload('{"v":1,"kind":"new_mail"}')).toEqual({
      v: 1,
      kind: 'new_mail',
      count: null,
    });
    expect(parsePushPayload('{"v":1,"kind":"new_mail","count":5}')).toEqual({
      v: 1,
      kind: 'new_mail',
      count: 5,
    });
    expect(parsePushPayload('{"v":1,"kind":"new_mail","count":0}')).toBeNull();
    expect(parsePushPayload('{"v":"1","kind":"test"}')).toBeNull();
  });
});
