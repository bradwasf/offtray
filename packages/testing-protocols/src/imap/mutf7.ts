/**
 * Modified UTF-7 mailbox name encoding (RFC 3501 section 5.1.3).
 * Printable US-ASCII except `&` is literal, `&` becomes `&-`, everything else
 * is UTF-16BE in modified base64 (`,` instead of `/`, no padding) between `&` and `-`.
 */

function encodeChunk(chars: string): string {
  const buf = Buffer.alloc(chars.length * 2);
  for (let i = 0; i < chars.length; i++) {
    buf.writeUInt16BE(chars.charCodeAt(i), i * 2);
  }
  return '&' + buf.toString('base64').replace(/=+$/, '').replace(/\//g, ',') + '-';
}

export function encodeMailboxName(name: string): string {
  let out = '';
  let pending = '';
  for (const ch of name) {
    const code = ch.charCodeAt(0);
    const printable = ch.length === 1 && code >= 0x20 && code <= 0x7e;
    if (printable) {
      if (pending) {
        out += encodeChunk(pending);
        pending = '';
      }
      out += ch === '&' ? '&-' : ch;
    } else {
      pending += ch;
    }
  }
  if (pending) {
    out += encodeChunk(pending);
  }
  return out;
}

export function decodeMailboxName(encoded: string): string {
  return encoded.replace(/&([^-]*)-/g, (_match, chunk: string) => {
    if (chunk === '') {
      return '&';
    }
    const buf = Buffer.from(chunk.replace(/,/g, '/'), 'base64');
    let out = '';
    for (let i = 0; i + 1 < buf.length; i += 2) {
      out += String.fromCharCode(buf.readUInt16BE(i));
    }
    return out;
  });
}
