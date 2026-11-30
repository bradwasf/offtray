/** Builders for synthetic raw RFC 5322 messages (CRLF line endings). */

export function crlf(lines: string[]): string {
  return lines.join('\r\n');
}

export function bytes(...chunks: Array<string | Uint8Array>): Uint8Array {
  const parts = chunks.map((c) =>
    typeof c === 'string' ? Buffer.from(c, 'latin1') : Buffer.from(c),
  );
  return new Uint8Array(Buffer.concat(parts));
}

export function utf8(value: string): Uint8Array {
  return new Uint8Array(Buffer.from(value, 'utf8'));
}

export const BASE_HEADERS = [
  'From: Ann Example <ann@example.com>',
  'To: Owner <owner@example.org>',
  'Subject: Hello',
  'Date: Tue, 06 Jan 2026 10:00:00 +0100',
  'Message-ID: <msg-1@example.com>',
  'MIME-Version: 1.0',
];

export function simpleMessage(
  extraHeaders: string[],
  body: string,
  contentType = 'text/plain; charset=utf-8',
): Uint8Array {
  return utf8(crlf([...BASE_HEADERS, ...extraHeaders, `Content-Type: ${contentType}`, '', body]));
}

export const PNG_BYTES = new Uint8Array([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
]);
