/** Byte-level helpers for hand-built (often deliberately broken) messages. */
import { formatRfc5322Date } from '../time';

export type Part = string | Uint8Array | number[];

/** Concatenates parts. Strings are UTF-8 unless wrapped with `latin1()`. */
export function bytes(...parts: Part[]): Uint8Array {
  return new Uint8Array(
    Buffer.concat(
      parts.map((p) =>
        typeof p === 'string'
          ? Buffer.from(p, 'utf8')
          : Buffer.from(p instanceof Uint8Array ? p : p),
      ),
    ),
  );
}

/** A string whose characters are written as single bytes (0-255). */
export function latin1(s: string): Uint8Array {
  return new Uint8Array(Buffer.from(s, 'latin1'));
}

export const CRLF = '\r\n';

export function b64(s: string | Uint8Array): string {
  const buf = typeof s === 'string' ? Buffer.from(s, 'utf8') : Buffer.from(s);
  return (buf.toString('base64').match(/.{1,76}/g) ?? []).join(CRLF);
}

export interface StdHeaderOptions {
  id: string;
  subject: string;
  date: number;
  from?: string;
  to?: string;
  messageId?: string | null;
  extra?: string[];
}

/** Conventional header lines for a fixture. Pass `messageId: null` to omit the Message-ID. */
export function stdHeaders(o: StdHeaderOptions): string[] {
  const lines = [
    `From: ${o.from ?? 'Edge Case Sender <sender@edge.example>'}`,
    `To: ${o.to ?? 'Fixture Recipient <recipient@edge.example>'}`,
    `Subject: ${o.subject}`,
    `Date: ${formatRfc5322Date(o.date)}`,
  ];
  if (o.messageId !== null) lines.push(`Message-ID: ${o.messageId ?? `<${o.id}@edge.example>`}`);
  lines.push(...(o.extra ?? []));
  return lines;
}

/** Joins header lines and a body into a message with CRLF line endings. */
export function message(headers: string[], ...body: Part[]): Uint8Array {
  return bytes(headers.join(CRLF), CRLF, CRLF, ...body);
}

/** A multipart/alternative text + HTML message with base64 parts. */
export function htmlMessage(
  headers: string[],
  text: string,
  html: string,
  boundary: string,
): Uint8Array {
  return message(
    [
      ...headers,
      'MIME-Version: 1.0',
      `Content-Type: multipart/alternative; boundary="${boundary}"`,
    ],
    `--${boundary}${CRLF}Content-Type: text/plain; charset=utf-8${CRLF}Content-Transfer-Encoding: base64${CRLF}${CRLF}`,
    b64(text),
    `${CRLF}--${boundary}${CRLF}Content-Type: text/html; charset=utf-8${CRLF}Content-Transfer-Encoding: base64${CRLF}${CRLF}`,
    b64(html),
    `${CRLF}--${boundary}--${CRLF}`,
  );
}
